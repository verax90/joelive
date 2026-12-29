// SPDX-License-Identifier: GPL-3.0-only
// Joelive, based on Midulive by midudev. Additional terms: see NOTICE.md.
//! Motor de Joelive en Linux, con la misma API que `src/engine` (macOS) da a
//! la UI. Los módulos que no dependen del sistema (FLV, RTMP, audio, salidas,
//! Twitch Enhanced Broadcasting, diagnóstico de GPU) son los de Midulive tal
//! cual; el resto se va escribiendo para Linux por fases.

#[path = "../engine/audio.rs"]
pub mod audio;
pub mod alert_media;
pub mod browser;
pub mod camera;
pub mod capture;
pub mod compositor;
pub mod core;
pub mod devices;
#[path = "../engine/enhanced.rs"]
pub mod enhanced;
#[path = "../engine/flv.rs"]
pub mod flv;
#[path = "../engine/governor.rs"]
mod governor;
#[path = "../engine/gpu.rs"]
pub mod gpu;
pub mod gpu_compositor;
#[path = "../engine/output.rs"]
pub mod output;
#[path = "../engine/recorder.rs"]
pub mod recorder;
pub mod replay;
#[path = "../engine/rtmp.rs"]
pub mod rtmp;
pub mod segment;
pub mod sounds;
pub mod now_playing;
pub mod weather;
pub mod spectrum;
pub mod sys;
pub mod text;
mod usage;
pub mod video;
pub mod video_encoder;
#[path = "../engine/voice.rs"]
pub mod voice;

pub use self::core::{DestStats, Engine, FrameHealth, Stats};
pub use self::output::DestState;
