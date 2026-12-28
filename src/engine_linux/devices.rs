//! Pantallas, ventanas, cámaras y micrófonos.
//!
//! En Linux la pantalla se elige en el diálogo del portal (ver `capture.rs`).
//! Micrófonos y audio del sistema llegan de PipeWire por GStreamer: la lista
//! sale del monitor de dispositivos y el id de cada micro es su `node.name`
//! (estable entre reinicios). Las cámaras están en `camera.rs`.

use super::audio::AudioInput;
use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub uuid: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub app: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShareableContent {
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,
}

/// En Linux no hay permiso previo: el portal pregunta al empezar a capturar.
pub fn screen_permission() -> bool {
    true
}

pub fn request_screen_permission() -> bool {
    true
}

/// En Wayland la pantalla o ventana concreta se elige en el diálogo del sistema
/// al empezar a capturar: hay una sola entrada, «Pantalla».
pub fn list_shareable() -> ShareableContent {
    let display = DisplayInfo { id: 0, uuid: String::new(), width: 1920, height: 1080 };
    ShareableContent { displays: vec![display], windows: Vec::new() }
}

pub fn display_names() -> HashMap<u32, String> {
    HashMap::from([(0, crate::i18n::tr("Pantalla (se elige al capturar)", "Screen (chosen when capturing)").to_string())])
}

pub fn main_display_id() -> u32 {
    0
}

/// Cámaras en color (V4L2). El id es la ruta del dispositivo.
pub fn list_cameras() -> Vec<DeviceInfo> {
    super::camera::list().into_iter().map(|c| DeviceInfo { id: c.path, name: c.name }).collect()
}

/// Una resolución de una cámara y las cadencias que da en ella.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraMode {
    pub width: u32,
    pub height: u32,
    /// Rangos de fps (mínimo, máximo), sin repetir y de más a menos fps.
    pub rates: Vec<(f64, f64)>,
    /// Formatos con nombre legible (MJPEG, YUY2…), sin repetir.
    pub pixel_formats: Vec<String>,
}

/// Lo que puede capturar una cámara y el modo que usa Joelive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraModes {
    /// De mayor a menor resolución.
    pub modes: Vec<CameraMode>,
    /// Modo en uso: ancho, alto y fps.
    pub active: Option<(u32, u32, Option<f64>)>,
}

/// Modos de la cámara `device_id` (vacío: la primera).
pub fn camera_modes(device_id: &str) -> CameraModes {
    super::camera::modes(device_id)
}

/// fps legibles: «30», «29,97» o «59,94» (con coma o punto según el idioma).
pub fn format_fps(rate: f64) -> String {
    let rounded = rate.round();
    let text = if (rate - rounded).abs() < 0.005 { format!("{rounded:.0}") } else { format!("{rate:.2}") };
    if crate::i18n::is_english() { text } else { text.replace('.', ",") }
}

/// Un rango de fps legible: «60» o «1–30».
pub fn format_fps_range((min, max): (f64, f64)) -> String {
    if (max - min).abs() < 0.01 { format_fps(max) } else { format!("{}–{}", format_fps(min), format_fps(max)) }
}

/// Micrófonos (fuentes de audio de PipeWire que no son monitores de una salida).
pub fn list_microphones() -> Vec<DeviceInfo> {
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Source"), None);
    if monitor.start().is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for device in monitor.devices() {
        let Some(props) = device.properties() else { continue };
        let Ok(id) = props.get::<String>("node.name") else { continue };
        if id.ends_with(".monitor") {
            continue;
        }
        out.push(DeviceInfo { id, name: device.display_name().to_string() });
    }
    monitor.stop();
    out
}

/// El micro por defecto del sistema: el que abre `pulsesrc` sin dispositivo.
/// Su nombre no se consulta (haría falta preguntar a PipeWire); vale el primero.
pub fn default_microphone() -> Option<DeviceInfo> {
    list_microphones().into_iter().next()
}

/// Captura de audio (micro o lo que suena en el equipo) hacia una entrada del
/// mezclador, en f32 estéreo a 48 kHz. Se cierra al soltarla.
pub struct AudioCapture {
    pipeline: gst::Pipeline,
}

/// Bloques cortos: el retardo de la captura se nota en el directo.
const PULSE_TIMING: &str = "buffer-time=40000 latency-time=10000";

impl AudioCapture {
    /// `device`: `node.name` de un micro; `None`, el micro por defecto.
    pub fn microphone(device: Option<&str>, input: Arc<AudioInput>) -> Result<Self> {
        let source = match device {
            Some(id) => format!("pulsesrc device={} {PULSE_TIMING}", quote(id)),
            None => format!("pulsesrc {PULSE_TIMING}"),
        };
        Self::start(&source, input, "micrófono")
    }

    /// Lo que suena en el equipo: el monitor de la salida por defecto.
    pub fn system(input: Arc<AudioInput>) -> Result<Self> {
        Self::start(&format!("pulsesrc device=@DEFAULT_MONITOR@ {PULSE_TIMING}"), input, "audio del sistema")
    }

    fn start(source: &str, input: Arc<AudioInput>, what: &str) -> Result<Self> {
        gst::init().context("GStreamer no arranca")?;
        let description = format!(
            "{source} ! audioconvert ! audioresample !              audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 !              appsink name=sink sync=false max-buffers=50"
        );
        let pipeline = gst::parse::launch(&description)
            .with_context(|| format!("no se pudo montar la captura de {what}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("la captura de {what} no es un gst::Pipeline"))?;
        let sink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("falta appsink"))?;
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
                        let (samples, _) = map.as_slice().as_chunks::<4>();
                        let pcm: Vec<f32> = samples.iter().map(|b| f32::from_le_bytes(*b)).collect();
                        input.push_interleaved(&pcm, 2, None);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        pipeline.set_state(gst::State::Playing).with_context(|| format!("la captura de {what} no arranca"))?;
        log::info!("Capturando {what} ({source})");
        Ok(Self { pipeline })
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Valor entre comillas para la descripción de un pipeline de GStreamer.
fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn name_from_unique_id(_id: &str) -> Option<String> {
    None
}
