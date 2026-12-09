//! Núcleo del motor en Linux.
//!
//! Misma API que `src/engine/core.rs` (macOS). Fase 2: un hilo compone el
//! lienzo principal (compositor provisional en CPU), lo codifica en H.264 por
//! VA-API y lo reparte a los destinos RTMP con el `Broadcaster` de Midulive.
//! Todavía sin audio, sin lienzo vertical, sin grabación ni Enhanced
//! Broadcasting: llegan en las siguientes fases.

use super::audio::Mixer;
use super::compositor;
use super::enhanced::EnhancedState;
use super::flv::{self, StreamInfo};
use super::gpu::{EncoderStatus, GpuSampler, GpuStats, Renderer};
use super::output::{BroadcastOptions, Broadcaster, DestState, Headers, OutputWorkers};
use super::sys::PixelBuffer;
use super::video_encoder::{KeyframeRequester, VideoEncoder, VideoEncoderConfig};
use crate::config::{AudioSettings, Canvas, Config, Destination, Scene, SourceKind, TransitionSettings, VideoSettings};
use crate::i18n::tr;
use anyhow::{Result, bail};
use parking_lot::{Mutex, RwLock};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct DestStats {
    pub id: u64,
    pub state: Option<DestState>,
    pub kbps: u32,
    pub dropped_frames: u64,
    /// Fotogramas de vídeo que llegaron a este destino (enviados + descartados).
    pub total_frames: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Levels {
    pub mic: (f32, f32),
    pub system: (f32, f32),
    pub master: (f32, f32),
    pub mic_live: bool,
    pub system_live: bool,
    pub mic_clipping: bool,
}

/// Bitrate de vídeo de un lienzo en marcha: el configurado y el que usa ahora.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasBitrate {
    pub canvas: Canvas,
    pub current: u32,
    pub target: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub render_fps: f32,
    pub streaming: bool,
    pub recording: bool,
    pub stream_secs: u64,
    pub record_secs: u64,
    pub frames_encoded: u64,
    pub frames_lagged: u64,
    pub frames_failed: u64,
    pub total_kbps: u32,
    pub dests: Vec<DestStats>,
    pub bitrates: Vec<CanvasBitrate>,
    pub record_bytes: u64,
    pub record_error: Option<String>,
    pub cpu_percent: f32,
    pub mem_mb: f32,
    pub gpu: GpuStats,
    pub encoders: Vec<EncoderStatus>,
    pub enhanced: Option<EnhancedState>,
}

/// Estado de la imagen de una fuente antes de emitir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameHealth {
    Missing,
    Black,
    Ok,
}

/// La emisión en curso: su codificador, su reparto y el hilo que compone.
struct Session {
    started: Instant,
    encoder: Arc<VideoEncoder>,
    broadcaster: Arc<RwLock<Option<Broadcaster>>>,
    bitrate_kbps: u32,
    stop: Arc<AtomicBool>,
    render: Option<JoinHandle<()>>,
}

struct Inner {
    mixer: Arc<Mixer>,
    chat_messages: Mutex<Arc<Vec<crate::config::ChatMessage>>>,
    gpu: Mutex<GpuSampler>,
    scene: Mutex<Arc<Scene>>,
    video: Mutex<VideoSettings>,
    preview: Mutex<Option<PixelBuffer>>,
    preview_tx: async_channel::Sender<()>,
    session: Mutex<Option<Session>>,
    output_workers: OutputWorkers,
    render_fps_x100: AtomicU32,
    frames_lagged: AtomicU64,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(config: &Config) -> (Self, async_channel::Receiver<()>) {
        let (tx, rx) = async_channel::bounded(1);
        let inner = Inner {
            mixer: Mixer::start(),
            chat_messages: Mutex::default(),
            gpu: Mutex::default(),
            scene: Mutex::new(Arc::new(config.active_scene().clone())),
            video: Mutex::new(config.video.clone()),
            preview: Mutex::default(),
            preview_tx: tx,
            session: Mutex::default(),
            output_workers: OutputWorkers::default(),
            render_fps_x100: AtomicU32::new(0),
            frames_lagged: AtomicU64::new(0),
        };
        log::info!("Motor de Linux (fase 2): colores en CPU, H.264 por GStreamer, sin audio");
        (Self { inner: Arc::new(inner) }, rx)
    }

    pub fn mixer(&self) -> &Arc<Mixer> {
        &self.inner.mixer
    }

    pub fn set_chat_messages(&self, messages: Vec<crate::config::ChatMessage>) {
        *self.inner.chat_messages.lock() = Arc::new(messages);
    }

    pub fn chat_messages(&self) -> Arc<Vec<crate::config::ChatMessage>> {
        self.inner.chat_messages.lock().clone()
    }

    pub fn set_chat_highlight(&self, _chat: Option<crate::config::ChatHighlight>) {}

    pub fn set_twitch_alert(&self, _alert: Option<crate::config::TwitchAlert>) {}

    pub fn set_scene(&self, scene: &Scene) {
        *self.inner.scene.lock() = Arc::new(scene.clone());
    }

    pub fn set_scenes(&self, _scenes: &[Scene]) {}

    pub fn set_source_geometry(&self, id: u64, canvas: Canvas, rect: crate::config::Rect, crop: crate::config::Crop) {
        let mut guard = self.inner.scene.lock();
        let mut scene = (**guard).clone();
        if let Some(source) = scene.sources.iter_mut().find(|s| s.id == id) {
            if canvas == Canvas::Main {
                (source.x, source.y, source.w, source.h) = rect;
                source.crop = crop;
            }
            *guard = Arc::new(scene);
        }
    }

    pub fn set_transition(&self, _transition: TransitionSettings) {}

    pub fn in_transition(&self) -> bool {
        false
    }

    pub fn set_video(&self, video: &VideoSettings) {
        *self.inner.video.lock() = video.clone();
    }

    pub fn set_vertical(&self, _size: Option<(u32, u32)>) {}

    pub fn set_preview_canvases(&self, _canvases: &[Canvas]) {}

    pub fn restart_capture(&self, _kind: &SourceKind) {}

    pub fn apply_audio(&self, audio: &AudioSettings) {
        let mixer = &self.inner.mixer;
        mixer.mic.set_volume(audio.mic_volume);
        mixer.mic.set_muted(audio.mic_muted);
    }

    pub fn check_audio_devices(&self) {}

    /// Los colores siempre tienen imagen; el resto todavía no se captura.
    pub fn frame_health(&self, scene: &Scene) -> Vec<(u64, FrameHealth)> {
        let health = |kind: &SourceKind| match kind {
            SourceKind::Color { .. } => FrameHealth::Ok,
            _ => FrameHealth::Missing,
        };
        scene.sources.iter().map(|s| (s.id, health(&s.kind))).collect()
    }

    pub fn preview_frame(&self, canvas: Canvas) -> Option<PixelBuffer> {
        if canvas != Canvas::Main {
            return None;
        }
        self.inner.preview.lock().clone()
    }

    pub fn set_preview_size(&self, _canvas: Canvas, _width: u32, _height: u32) {}

    pub fn preview_seen(&self) {}

    pub fn preview_visible(&self) -> bool {
        false
    }

    pub fn chat_rect(&self, _canvas: Canvas) -> Option<(f32, f32, f32, f32)> {
        None
    }

    pub fn native_size(&self, _source_id: u64) -> Option<(f32, f32)> {
        None
    }

    pub fn is_streaming(&self) -> bool {
        self.inner.session.lock().is_some()
    }

    pub fn is_recording(&self) -> bool {
        false
    }

    pub fn start_stream(&self, config: &Config) -> Result<()> {
        if self.is_streaming() {
            return Ok(());
        }
        let destinations: Vec<Destination> =
            config.destinations.iter().filter(|d| d.enabled && d.is_configured()).map(Destination::for_stream).collect();
        if destinations.is_empty() {
            bail!(tr(
                "No hay destinos activos con servidor y clave. Configúralos en Ajustes → Emisión.",
                "No active destinations with a server and stream key. Set them up in Settings → Stream.",
            ));
        }
        let (main, vertical): (Vec<_>, Vec<_>) =
            destinations.into_iter().partition(|d| config.dest_canvas(d) == Canvas::Main);
        for dest in &vertical {
            log::warn!("{}: el lienzo vertical todavía no está en Linux; no se emite a este destino", dest.name);
        }
        if main.is_empty() {
            bail!(tr("El lienzo vertical todavía no funciona en Linux", "The vertical canvas doesn't work on Linux yet"));
        }
        for dest in &main {
            super::rtmp::parse_url(&dest.server).map_err(|e| anyhow::anyhow!("{}: {e}", dest.name))?;
        }

        let video = config.video.clone();
        *self.inner.video.lock() = video.clone();
        let bitrate_kbps = config.output.video_bitrate_kbps;
        let broadcaster: Arc<RwLock<Option<Broadcaster>>> = Arc::default();
        let to_outputs = broadcaster.clone();
        let encoder = VideoEncoder::start(
            &VideoEncoderConfig {
                width: video.width,
                height: video.height,
                fps: video.fps,
                bitrate_kbps,
                keyframe_interval_sec: config.output.keyframe_interval_sec,
            },
            Box::new(move |pkt| {
                if let Some(b) = to_outputs.read().as_ref() {
                    b.push(&pkt);
                }
            }),
        )?;
        let weak = Arc::downgrade(&encoder);
        let request_keyframe: KeyframeRequester = Arc::new(move |_, need| {
            if let Some(encoder) = weak.upgrade() {
                encoder.request(need);
            }
        });
        let options = BroadcastOptions {
            hevc: false,
            auto_reconnect: config.output.auto_reconnect,
            max_reconnect_attempts: None,
            video_tracks: 1,
        };
        let b = Broadcaster::start(self.inner.output_workers.clone(), &main, options, Headers::default(), request_keyframe);
        b.push(&flv::metadata_packet(&StreamInfo {
            width: video.width,
            height: video.height,
            fps: video.fps,
            video_kbps: bitrate_kbps,
            audio_kbps: 0,
            hevc: false,
        }));
        *broadcaster.write() = Some(b);

        let stop = Arc::new(AtomicBool::new(false));
        let render = self.spawn_render(encoder.clone(), stop.clone())?;
        *self.inner.session.lock() =
            Some(Session { started: Instant::now(), encoder, broadcaster, bitrate_kbps, stop, render: Some(render) });
        let names: Vec<&str> = main.iter().map(|d| d.name.as_str()).collect();
        log::info!(
            "Emisión iniciada: {} · {}×{}@{} · {} kbps · sin audio",
            names.join(", "), video.width, video.height, video.fps, bitrate_kbps,
        );
        Ok(())
    }

    /// Hilo que compone el lienzo al ritmo de los fps y lo manda al codificador.
    fn spawn_render(&self, encoder: Arc<VideoEncoder>, stop: Arc<AtomicBool>) -> Result<JoinHandle<()>> {
        let inner = self.inner.clone();
        let handle = std::thread::Builder::new().name("joelive-render".into()).spawn(move || {
            let start = Instant::now();
            let mut rendered = 0u32;
            let mut window = Instant::now();
            while !stop.load(Ordering::Acquire) {
                let video = inner.video.lock().clone();
                let fps = video.fps.max(1);
                let (_, _, next) = super::sys::video_ticks(Instant::now(), fps);
                let scene = inner.scene.lock().clone();
                let frame = compositor::compose_bgra(&scene, Canvas::Main, video.width, video.height);
                let pts = start.elapsed().as_nanos() as u64;
                *inner.preview.lock() = Some(PixelBuffer::new(video.width as usize, video.height as usize, frame.clone()));
                let _ = inner.preview_tx.try_send(());
                encoder.push_bgra(frame, pts, 1_000_000_000 / u64::from(fps));
                rendered += 1;
                let elapsed = window.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    let fps_now = rendered as f32 / elapsed.as_secs_f32();
                    inner.render_fps_x100.store((fps_now * 100.0) as u32, Ordering::Relaxed);
                    (rendered, window) = (0, Instant::now());
                }
                match next.checked_duration_since(Instant::now()) {
                    Some(wait) => std::thread::sleep(wait),
                    None => {
                        inner.frames_lagged.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        })?;
        Ok(handle)
    }

    pub fn add_destination(&self, dest: &Destination, config: &Config) -> Result<()> {
        if config.dest_canvas(dest) != Canvas::Main {
            bail!(tr("El lienzo vertical todavía no funciona en Linux", "The vertical canvas doesn't work on Linux yet"));
        }
        if let Some(session) = self.inner.session.lock().as_ref()
            && let Some(b) = session.broadcaster.write().as_mut()
        {
            b.add(&dest.for_stream());
        }
        Ok(())
    }

    pub fn remove_destination(&self, id: u64) {
        if let Some(session) = self.inner.session.lock().as_ref()
            && let Some(b) = session.broadcaster.write().as_mut()
        {
            b.remove(id);
        }
    }

    pub fn resync_stream(&self) -> bool {
        false
    }

    pub fn stop_stream(&self) {
        let Some(mut session) = self.inner.session.lock().take() else { return };
        session.stop.store(true, Ordering::Release);
        if let Some(render) = session.render.take() {
            let _ = render.join();
        }
        session.encoder.stop();
        if let Some(b) = session.broadcaster.write().take() {
            b.stop();
        }
        self.inner.render_fps_x100.store(0, Ordering::Relaxed);
        log::info!("Emisión detenida tras {} s", session.started.elapsed().as_secs());
    }

    pub fn start_record(&self, _config: &Config) -> Result<PathBuf> {
        bail!(tr("Grabar todavía no funciona en Linux", "Recording doesn't work on Linux yet"));
    }

    pub fn stop_record(&self) -> Option<PathBuf> {
        None
    }

    pub fn levels(&self) -> Levels {
        let mixer = &self.inner.mixer;
        Levels {
            mic: mixer.mic.take_peak(),
            system: mixer.system.take_peak(),
            master: mixer.take_master_peak(),
            mic_live: mixer.mic.is_live(),
            system_live: mixer.system.is_live(),
            mic_clipping: mixer.mic.clipping(),
        }
    }

    pub fn stats(&self) -> Stats {
        let gpu = self.inner.gpu.lock().sample(&Renderer::Pending);
        let mut stats = Stats {
            gpu,
            render_fps: self.inner.render_fps_x100.load(Ordering::Relaxed) as f32 / 100.0,
            frames_lagged: self.inner.frames_lagged.load(Ordering::Relaxed),
            ..Stats::default()
        };
        if let Some(session) = self.inner.session.lock().as_ref() {
            stats.streaming = true;
            stats.stream_secs = session.started.elapsed().as_secs();
            stats.frames_encoded = session.encoder.frames_encoded.load(Ordering::Relaxed);
            stats.bitrates =
                vec![CanvasBitrate { canvas: Canvas::Main, current: session.bitrate_kbps, target: session.bitrate_kbps }];
            if let Some(b) = session.broadcaster.read().as_ref() {
                stats.dests = b
                    .statuses()
                    .iter()
                    .map(|s| DestStats {
                        id: s.id,
                        state: Some(s.state()),
                        kbps: s.kbps.load(Ordering::Relaxed),
                        dropped_frames: s.dropped_frames.load(Ordering::Relaxed),
                        total_frames: s.total_frames.load(Ordering::Relaxed),
                    })
                    .collect();
                stats.total_kbps = stats.dests.iter().map(|d| d.kbps).sum();
            }
        }
        stats
    }

    pub fn wait_for_outputs(&self) {
        self.inner.output_workers.wait();
    }

    pub fn shutdown(&self) {
        self.stop_stream();
        self.inner.mixer.shutdown();
    }
}
