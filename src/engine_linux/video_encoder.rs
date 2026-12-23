//! Codificación de vídeo en Linux: GStreamer con el codificador VA-API de la GPU
//! (`vah264enc`), y x264 si no hay VA-API.
//!
//! Recibe los fotogramas del lienzo en BGRA; `vapostproc` los pasa a NV12 en la
//! GPU y `h264parse` entrega H.264 en formato AVC: la cabecera de secuencia
//! (`codec_data`, un AVCDecoderConfigurationRecord) y los NALU con prefijo de
//! longitud, que es justo lo que espera FLV. Cada paquete sale como
//! `MediaPacket` por `PacketSink`, igual que el codificador de macOS.

use super::flv::{self, MediaPacket};
use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// En Linux sólo se codifica en H.264 por ahora.
pub fn hevc_available() -> bool {
    false
}

/// Para qué hace falta un keyframe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeNeed {
    /// Un destino o una grabación empieza (o se resincroniza): en el siguiente frame.
    Now,
    /// Un destino descartó frames por congestión: basta el siguiente GOP.
    Recovery,
}

/// Pide un keyframe en la pista indicada (`None`: todas).
pub type KeyframeRequester = Arc<dyn Fn(Option<u8>, KeyframeNeed) + Send + Sync>;

pub type PacketSink = Box<dyn Fn(MediaPacket) + Send + Sync>;

pub struct VideoEncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub keyframe_interval_sec: u32,
    /// Para grabar: `bitrate_kbps` es el máximo y las escenas quietas gastan
    /// menos. Emitiendo va constante (CBR), que es lo que piden las plataformas.
    pub variable: bool,
}

pub struct VideoEncoder {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    appsink: gst_app::AppSink,
    encoder: gst::Element,
    kbps: AtomicU32,
    keyframe_now: AtomicBool,
    /// Si se atienden las peticiones de keyframe (no con VA-API: ver `push_bgra`).
    forced_keyframes: bool,
    /// Qué codificador se usa, para el log y la barra de estado.
    pub label: &'static str,
    pub frames_encoded: Arc<AtomicU64>,
}

/// Un fotograma compartido con el preview: el codificador lo lee sin copiarlo.
struct Shared(Arc<Vec<u8>>);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl VideoEncoder {
    pub fn start(config: &VideoEncoderConfig, sink: PacketSink) -> Result<Arc<Self>> {
        gst::init().context("GStreamer no arranca")?;
        let (w, h, fps) = (config.width, config.height, config.fps.max(1));
        let gop = (fps * config.keyframe_interval_sec.max(1)).max(1);
        let kbps = config.bitrate_kbps.max(100);
        let rate_control = if config.variable { "vbr" } else { "cbr" };
        let (encoder, label) = if gst::ElementFactory::find("vah264enc").is_some() {
            (
                format!(
                    "vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! \
                     vah264enc name=enc bitrate={kbps} key-int-max={gop} rate-control={rate_control} b-frames=0"
                ),
                "H.264 VA-API (GPU)",
            )
        } else if gst::ElementFactory::find("x264enc").is_some() {
            log::warn!("Sin vah264enc (gstreamer1.0-plugins-bad): se codifica en la CPU con x264");
            (
                format!(
                    "videoconvert ! video/x-raw,format=NV12 ! \
                     x264enc name=enc bitrate={kbps} key-int-max={gop} bframes=0 tune=zerolatency speed-preset=veryfast"
                ),
                "H.264 x264 (CPU)",
            )
        } else {
            return Err(anyhow!(
                "No hay codificador H.264: instala gstreamer1.0-plugins-bad (VA-API) o gstreamer1.0-plugins-ugly (x264)"
            ));
        };
        // JOELIVE_FORCE_KEYFRAMES=1 los fuerza también con VA-API (para probar otros drivers).
        let forced_keyframes = !label.contains("VA-API") || std::env::var_os("JOELIVE_FORCE_KEYFRAMES").is_some();
        let description = format!(
            "appsrc name=src is-live=true format=time max-bytes=0 max-buffers=3 leaky-type=downstream \
               caps=video/x-raw,format=BGRA,width={w},height={h},framerate={fps}/1 ! \
             {encoder} ! h264parse ! video/x-h264,stream-format=avc,alignment=au ! \
             appsink name=sink sync=false max-buffers=16"
        );
        let pipeline = gst::parse::launch(&description)
            .context("no se pudo montar el pipeline de vídeo")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("el pipeline de vídeo no es un gst::Pipeline"))?;
        let src = pipeline
            .by_name("src")
            .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .ok_or_else(|| anyhow!("falta appsrc"))?;
        let appsink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("falta appsink"))?;

        let encoder = pipeline.by_name("enc").ok_or_else(|| anyhow!("falta el codificador"))?;

        // `vah264enc` renumera los tiempos como si nunca faltara un fotograma: con
        // el equipo apurado, el vídeo se adelantaría al sonido para siempre. Se
        // apunta la hora de cada uno al entrar; salen en el mismo orden (sin B).
        let times: Arc<Mutex<VecDeque<u64>>> = Arc::default();
        let entering = times.clone();
        encoder.static_pad("sink").ok_or_else(|| anyhow!("el codificador no tiene entrada"))?.add_probe(
            gst::PadProbeType::BUFFER,
            move |_, info| {
                if let Some(pts) = info.buffer().and_then(|b| b.pts()) {
                    entering.lock().push_back(pts.mseconds());
                }
                gst::PadProbeReturn::Ok
            },
        );

        let frames_encoded = Arc::new(AtomicU64::new(0));
        let counter = frames_encoded.clone();
        let mut sent_config: Option<Vec<u8>> = None;
        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |appsink| {
                    let sample = appsink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    // La cabecera de secuencia va en las caps; se manda al empezar y si cambia.
                    let codec_data = sample
                        .caps()
                        .and_then(|caps| caps.structure(0))
                        .and_then(|s| s.get::<gst::Buffer>("codec_data").ok())
                        .and_then(|b| b.map_readable().ok().map(|m| m.as_slice().to_vec()));
                    if let Some(config) = codec_data
                        && sent_config.as_ref() != Some(&config)
                    {
                        sink(flv::video_sequence_header_track(&config, false, 0));
                        sent_config = Some(config);
                    }
                    let Some(buffer) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                    let Ok(map) = buffer.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
                    let keyframe = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    let Some(ts_ms) = times.lock().pop_front() else {
                        log::warn!("El codificador entregó un fotograma de más");
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let data = map.as_slice();
                    let packet = flv::video_frame_track(data.len(), keyframe, ts_ms as u32, 0, false, 0, |dst| {
                        dst.extend_from_slice(data);
                        true
                    });
                    if let Some(packet) = packet {
                        sink(packet);
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        watch_errors(&pipeline);
        pipeline.set_state(gst::State::Playing).context("el pipeline de vídeo no arranca")?;
        log::info!("Codificador: {label} · {w}×{h}@{fps} · {kbps} kbps {} · GOP {gop}", rate_control.to_uppercase());
        Ok(Arc::new(Self {
            pipeline,
            src,
            appsink,
            encoder,
            kbps: AtomicU32::new(kbps),
            keyframe_now: AtomicBool::new(false),
            forced_keyframes,
            label,
            frames_encoded,
        }))
    }

    /// Codifica un fotograma BGRA del lienzo. `pts_ns` cuenta desde el inicio
    /// de la emisión. Nunca bloquea: si la GPU va atrasada, appsrc descarta.
    pub fn push_bgra(&self, bgra: Arc<Vec<u8>>, pts_ns: u64, duration_ns: u64) {
        // Con vah264enc + iHD (26.4), forzar un IDR a mitad de GOP o rompe el
        // codificador («vaEndPicture: internal encoding error», el vídeo se para)
        // o se ignora, según el fotograma (medido: fotograma 45 rompe, 30 y 60 se
        // ignoran). Así que con VA-API no se fuerza: quien se une o se reconecta
        // espera al siguiente keyframe natural (como mucho un GOP).
        if self.forced_keyframes && self.keyframe_now.swap(false, Ordering::AcqRel) {
            // Hacia arriba desde el final: lo atiende el codificador en el siguiente frame.
            let event = gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build();
            if !self.appsink.send_event(event) {
                log::warn!("El codificador no aceptó la petición de keyframe");
            }
        }
        let mut buffer = gst::Buffer::from_slice(Shared(bgra));
        if let Some(b) = buffer.get_mut() {
            b.set_pts(gst::ClockTime::from_nseconds(pts_ns));
            b.set_duration(gst::ClockTime::from_nseconds(duration_ns));
        }
        if let Err(e) = self.src.push_buffer(buffer) {
            log::warn!("El codificador rechazó un fotograma: {e:?}");
        }
    }

    pub fn request(&self, need: KeyframeNeed) {
        // En congestión basta el siguiente GOP (como en macOS).
        if need == KeyframeNeed::Now {
            self.keyframe_now.store(true, Ordering::Release);
        }
    }

    pub fn bitrate_kbps(&self) -> u32 {
        self.kbps.load(Ordering::Relaxed)
    }

    /// Cambia el bitrate con el codificador en marcha.
    pub fn set_bitrate(&self, kbps: u32) {
        let kbps = kbps.max(100);
        if self.kbps.swap(kbps, Ordering::Relaxed) != kbps {
            self.encoder.set_property("bitrate", kbps);
        }
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Registra los errores del pipeline (un codificador que falla no avisa de otro modo).
fn watch_errors(pipeline: &gst::Pipeline) {
    let Some(bus) = pipeline.bus() else { return };
    let spawned = std::thread::Builder::new().name("joelive-gst-bus".into()).spawn(move || {
        use gst::MessageView;
        for msg in bus.iter_timed(gst::ClockTime::NONE) {
            match msg.view() {
                MessageView::Error(e) => {
                    let source = e.src().map(|s| s.path_string().to_string()).unwrap_or_default();
                    log::error!("Codificador de vídeo: {} ({source}; {:?})", e.error(), e.debug());
                }
                MessageView::Warning(w) => log::warn!("Codificador de vídeo: {}", w.error()),
                MessageView::StateChanged(change) if change.current() == gst::State::Null => {
                    if change.src().is_some_and(|s| s.type_() == gst::Pipeline::static_type()) {
                        break;
                    }
                }
                _ => {}
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("Sin vigilancia de errores del codificador: {e}");
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    use std::time::Duration;

    /// Si el equipo va justo faltan fotogramas: los que hay siguen saliendo a su
    /// hora (si no, el vídeo se adelanta al sonido).
    #[test]
    fn frames_keep_their_time_when_some_are_missing() {
        let packets: Arc<parking_lot::Mutex<Vec<(u32, i32)>>> = Arc::default();
        let sink = packets.clone();
        let config = VideoEncoderConfig { width: 640, height: 360, fps: 30, bitrate_kbps: 1500, keyframe_interval_sec: 1, variable: false };
        let Ok(encoder) = VideoEncoder::start(
            &config,
            Box::new(move |pkt| {
                if !pkt.header {
                    let cts = i32::from_be_bytes([0, pkt.data[2], pkt.data[3], pkt.data[4]]) << 8 >> 8;
                    sink.lock().push((pkt.ts_ms, cts));
                }
            }),
        ) else {
            return;
        };
        // 2 s a 30 fps, pero entre el 0,5 y el 1,5 sólo llega uno de cada tres.
        let sent: Vec<u64> = (0..60u64).filter(|i| !(15..45).contains(i) || i % 3 == 0).map(|i| i * 1000 / 30).collect();
        for ms in &sent {
            encoder.push_bgra(Arc::new(vec![(*ms % 251) as u8; 640 * 360 * 4]), ms * 1_000_000, 33_333_333);
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(500));
        encoder.stop();
        let got = packets.lock().clone();
        let shown: Vec<i64> = got.iter().map(|(dts, cts)| i64::from(*dts) + i64::from(*cts)).collect();
        // Al arrancar puede descartarse alguno (nunca bloquea); el resto, a su hora.
        assert!(shown.len() + 5 >= sent.len(), "{} de {}", shown.len(), sent.len());
        assert!(shown.is_sorted_by(|a, b| a < b), "{shown:?}");
        assert!(shown.iter().all(|t| sent.contains(&(*t as u64))), "{shown:?}\n{sent:?}");
        assert_eq!(shown.last().map(|t| *t as u64), sent.last().copied());
    }
}
