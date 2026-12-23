// SPDX-License-Identifier: GPL-3.0-only
//! Archivos de vídeo como fuente, por GStreamer (`playbin`).
//!
//! La imagen queda en BGRA, como la de las cámaras; el sonido entra en la
//! mezcla del directo como un micrófono más (no sale por los altavoces).

use super::audio::{AudioInput, Mixer};
use super::capture::Frame;
use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Nunca más grande que esto: el fotograma pasa por la memoria.
const VIDEO_SINK: &str = "videoconvertscale n-threads=2 ! \
    video/x-raw,format=BGRA,width=[1,1920],height=[1,1080],pixel-aspect-ratio=1/1 ! \
    appsink name=sink max-buffers=2";
const AUDIO_SINK: &str = "audioconvert ! audioresample ! \
    audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved ! \
    appsink name=sink max-buffers=50";

pub struct VideoPlayer {
    pub path: String,
    playbin: gst::Element,
    latest: Arc<Mutex<Option<Frame>>>,
    pub frames: Arc<AtomicU64>,
    audio: Arc<AudioInput>,
    looping: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    /// Llegó al final (sin bucle) o falló.
    ended: Arc<AtomicBool>,
}

/// Un sumidero de playbin que acaba en un appsink.
fn sink_bin(description: &str) -> Result<(gst::Bin, gst_app::AppSink)> {
    let bin = gst::parse::bin_from_description(description, true).context("sumidero del vídeo")?;
    let sink = bin.by_name("sink").and_then(|e| e.downcast::<gst_app::AppSink>().ok()).ok_or_else(|| anyhow!("falta appsink"))?;
    Ok((bin, sink))
}

impl VideoPlayer {
    pub fn start(path: &str, looping: bool, muted: bool, mixer: &Mixer) -> Result<Self> {
        let player = Self::open(path, looping, muted, Some(mixer))?;
        player.playbin.set_state(gst::State::Playing).with_context(|| format!("no se pudo abrir «{path}»"))?;
        log::info!("Vídeo abierto: {path}");
        Ok(player)
    }

    /// Reproduce una vez, sin sonido, desde `from` y a `speed` (1 = normal).
    /// Espera a que el archivo esté listo.
    pub fn start_clip(path: &str, from: std::time::Duration, speed: f64) -> Result<Self> {
        let player = Self::open(path, false, true, None)?;
        player.playbin.set_state(gst::State::Paused).with_context(|| format!("no se pudo abrir «{path}»"))?;
        let (ready, _, _) = player.playbin.state(gst::ClockTime::from_seconds(5));
        ready.with_context(|| format!("no se pudo preparar «{path}»"))?;
        let from = gst::ClockTime::from_nseconds(from.as_nanos() as u64);
        player
            .playbin
            .seek(speed, gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, gst::SeekType::Set, from, gst::SeekType::End, gst::ClockTime::ZERO)
            .context("no se pudo saltar al principio de la repetición")?;
        player.playbin.set_state(gst::State::Playing)?;
        Ok(player)
    }

    /// Con `mixer`, el sonido entra en la mezcla; sin él, sólo la imagen.
    fn open(path: &str, looping: bool, muted: bool, mixer: Option<&Mixer>) -> Result<Self> {
        gst::init().context("no se pudo iniciar GStreamer")?;
        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| anyhow!("ruta no válida {path}: {e}"))?;
        let playbin = gst::ElementFactory::make("playbin").property("uri", uri.as_str()).build().context("playbin")?;
        let latest: Arc<Mutex<Option<Frame>>> = Arc::default();
        let frames = Arc::new(AtomicU64::new(0));
        let (bin, sink) = sink_bin(VIDEO_SINK)?;
        // El primer fotograma se ve ya con el vídeo preparándose.
        let show = {
            let (latest, frames) = (latest.clone(), frames.clone());
            move |sample: &gst::Sample| {
                if let Some(frame) = to_frame(sample) {
                    *latest.lock() = Some(frame);
                    frames.fetch_add(1, Ordering::Relaxed);
                }
            }
        };
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    show(&sink.pull_sample().map_err(|_| gst::FlowError::Eos)?);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        playbin.set_property("video-sink", &bin);

        let audio = Arc::new(AudioInput::default());
        audio.set_muted(muted);
        let (bin, sink) = sink_bin(AUDIO_SINK)?;
        let input = audio.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
                        let samples: Vec<f32> =
                            map.as_slice().chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                        input.push_interleaved(&samples, 2, Some(std::time::Instant::now()));
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        playbin.set_property("audio-sink", &bin);
        match mixer {
            Some(mixer) => mixer.add_input(&audio),
            None => playbin.set_property_from_str("flags", "video"),
        }

        let player = Self {
            path: path.to_string(),
            playbin,
            latest,
            frames,
            audio,
            looping: Arc::new(AtomicBool::new(looping)),
            stopped: Arc::default(),
            ended: Arc::default(),
        };
        player.watch()?;
        Ok(player)
    }

    /// Hilo que vuelve al principio al acabar (si va en bucle) y anota errores.
    fn watch(&self) -> Result<()> {
        let bus = self.playbin.bus().context("bus")?;
        let playbin = self.playbin.downgrade();
        let (looping, stopped, path) = (self.looping.clone(), self.stopped.clone(), self.path.clone());
        let done = self.ended.clone();
        std::thread::Builder::new().name("joelive-video".into()).spawn(move || {
            let mut ended = false;
            while !stopped.load(Ordering::Acquire) {
                let message = bus.timed_pop_filtered(
                    gst::ClockTime::from_mseconds(100),
                    &[gst::MessageType::Eos, gst::MessageType::Error],
                );
                match message.as_ref().map(|m| m.view()) {
                    Some(gst::MessageView::Eos(_)) => {
                        ended = true;
                        done.store(!looping.load(Ordering::Relaxed), Ordering::Release);
                    }
                    Some(gst::MessageView::Error(e)) => {
                        log::error!("Vídeo {path}: {} ({:?})", e.error(), e.debug());
                        done.store(true, Ordering::Release);
                        return;
                    }
                    _ => {}
                }
                // También si se activa el bucle con el vídeo ya acabado.
                if ended && looping.load(Ordering::Relaxed) {
                    ended = false;
                    let Some(playbin) = playbin.upgrade() else { return };
                    if let Err(e) = playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, gst::ClockTime::ZERO) {
                        log::warn!("Vídeo {path}: no se pudo volver al principio: {e}");
                        return;
                    }
                }
            }
        })?;
        Ok(())
    }

    pub fn set_options(&self, looping: bool, muted: bool) {
        self.looping.store(looping, Ordering::Relaxed);
        self.audio.set_muted(muted);
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Frame> {
        self.latest.lock().clone()
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

fn to_frame(sample: &gst::Sample) -> Option<Frame> {
    let info = gstreamer_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let map = sample.buffer()?.map_readable().ok()?;
    let (width, height, stride) = (info.width() as usize, info.height() as usize, info.stride()[0] as usize);
    let data = map.as_slice();
    if data.len() < stride * height {
        return None;
    }
    let bgra = if stride == width * 4 {
        data[..width * height * 4].to_vec()
    } else {
        data.chunks(stride).take(height).flat_map(|row| &row[..width * 4]).copied().collect()
    };
    Some(Frame { width, height, bgra: Arc::new(bgra) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let limit = Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(Instant::now() < limit, "sin {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Un vídeo de 1 s, 4K y rojo, con o sin tono: se ve sin deformar, se oye
    /// en la mezcla, y vuelve a empezar.
    #[test]
    fn plays_loops_and_mixes_its_audio() {
        gst::init().unwrap();
        let dir = std::env::temp_dir().join(format!("joelive-video-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, audio: &str| {
            let path = dir.join(name).to_string_lossy().to_string();
            let line = format!(
                "videotestsrc pattern=red num-buffers=10 ! video/x-raw,width=3840,height=2160,framerate=10/1 ! jpegenc ! mux. \
                 {audio} matroskamux name=mux ! filesink location=\"{path}\""
            );
            let pipeline = gst::parse::launch(&line).unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            let end = pipeline.bus().unwrap().timed_pop_filtered(
                gst::ClockTime::from_seconds(20),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
            assert!(matches!(end.as_ref().map(|m| m.view()), Some(gst::MessageView::Eos(_))), "{end:?}");
            pipeline.set_state(gst::State::Null).unwrap();
            path
        };
        let mixer = Mixer::start();
        let loud = make("tono.mkv", "audiotestsrc num-buffers=47 samplesperbuffer=1024 volume=0.5 ! audio/x-raw,rate=48000,channels=2 ! mux.");
        let player = VideoPlayer::start(&loud, true, false, &mixer).unwrap();
        wait_until("sonido", || mixer.take_master_peak().0 > 0.2);
        wait_until("segunda vuelta", || player.frames.load(Ordering::Relaxed) > 14);
        let frame = player.latest().unwrap();
        assert_eq!((frame.width, frame.height), (1920, 1080), "reducido sin deformarse");
        let pixel = &frame.bgra[..4];
        assert!(pixel[2] > 200 && pixel[0] < 60 && pixel[3] == 255, "rojo opaco: {pixel:?}");
        player.set_options(true, true);
        std::thread::sleep(Duration::from_millis(400));
        mixer.take_master_peak();
        std::thread::sleep(Duration::from_millis(200));
        assert!(mixer.take_master_peak().0 < 0.01, "silenciado");
        drop(player);

        // Sin pista de audio también se ve; sin bucle, se queda en el último.
        let silent = make("mudo.mkv", "");
        let player = VideoPlayer::start(&silent, false, false, &mixer).unwrap();
        wait_until("imagen sin audio", || player.frames.load(Ordering::Relaxed) >= 10);
        std::thread::sleep(Duration::from_millis(500));
        assert!(player.frames.load(Ordering::Relaxed) <= 11, "no vuelve a empezar");
        assert!(player.latest().is_some());
        drop(player);
        mixer.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}
