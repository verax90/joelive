//! Núcleo del motor en Linux.
//!
//! Misma API que `src/engine/core.rs` (macOS). Fase 1: guarda lo que la UI le
//! dice (escenas, transición, chat…) y da estadísticas vacías, pero todavía
//! no compone ni emite: `start_stream` y `start_record` lo dicen con un error.

use super::audio::Mixer;
use super::enhanced::EnhancedState;
use super::gpu::{EncoderStatus, GpuSampler, GpuStats, Renderer};
use super::output::DestState;
use super::sys::PixelBuffer;
use crate::config::{AudioSettings, Canvas, Config, Destination, Scene, SourceKind, TransitionSettings, VideoSettings};
use crate::i18n::tr;
use anyhow::{Result, bail};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;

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

struct Inner {
    mixer: Arc<Mixer>,
    chat_messages: Mutex<Arc<Vec<crate::config::ChatMessage>>>,
    gpu: Mutex<GpuSampler>,
    _preview_tx: async_channel::Sender<()>,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(_config: &Config) -> (Self, async_channel::Receiver<()>) {
        let (tx, rx) = async_channel::bounded(1);
        let inner = Inner {
            mixer: Mixer::start(),
            chat_messages: Mutex::default(),
            gpu: Mutex::default(),
            _preview_tx: tx,
        };
        log::info!("Motor de Linux (fase 1): sin composición ni emisión todavía");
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

    pub fn set_scene(&self, _scene: &Scene) {}

    pub fn set_scenes(&self, _scenes: &[Scene]) {}

    pub fn set_source_geometry(&self, _id: u64, _canvas: Canvas, _rect: crate::config::Rect, _crop: crate::config::Crop) {}

    pub fn set_transition(&self, _transition: TransitionSettings) {}

    pub fn in_transition(&self) -> bool {
        false
    }

    pub fn set_video(&self, _video: &VideoSettings) {}

    pub fn set_vertical(&self, _size: Option<(u32, u32)>) {}

    pub fn set_preview_canvases(&self, _canvases: &[Canvas]) {}

    pub fn restart_capture(&self, _kind: &SourceKind) {}

    pub fn apply_audio(&self, audio: &AudioSettings) {
        let mixer = &self.inner.mixer;
        mixer.mic.set_volume(audio.mic_volume);
        mixer.mic.set_muted(audio.mic_muted);
    }

    pub fn check_audio_devices(&self) {}

    /// Sin capturas todavía: ninguna fuente tiene imagen.
    pub fn frame_health(&self, scene: &Scene) -> Vec<(u64, FrameHealth)> {
        scene.sources.iter().map(|s| (s.id, FrameHealth::Missing)).collect()
    }

    pub fn preview_frame(&self, _canvas: Canvas) -> Option<PixelBuffer> {
        None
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
        false
    }

    pub fn is_recording(&self) -> bool {
        false
    }

    pub fn start_stream(&self, _config: &Config) -> Result<()> {
        bail!(tr("Emitir todavía no funciona en Linux", "Streaming doesn't work on Linux yet"));
    }

    pub fn add_destination(&self, _dest: &Destination, _config: &Config) -> Result<()> {
        bail!(tr("Emitir todavía no funciona en Linux", "Streaming doesn't work on Linux yet"));
    }

    pub fn remove_destination(&self, _id: u64) {}

    pub fn resync_stream(&self) -> bool {
        false
    }

    pub fn stop_stream(&self) {}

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
        Stats { gpu, ..Stats::default() }
    }

    pub fn wait_for_outputs(&self) {}

    pub fn shutdown(&self) {
        self.inner.mixer.shutdown();
    }
}
