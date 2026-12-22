//! Cámaras V4L2 por GStreamer (`v4l2src`). El fotograma más reciente queda
//! en BGRA a la resolución nativa; el compositor lo encaja en su rectángulo.

use super::capture::Frame;
use super::devices::{CameraMode, CameraModes};
use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Una cámara del monitor de dispositivos que da imagen en color.
pub struct CameraDevice {
    /// Ruta del dispositivo (`/dev/videoN`): es el id de la fuente.
    pub path: String,
    pub name: String,
    /// Modo elegido (caps de GStreamer): ver `best_mode`.
    pub mode: Option<String>,
    caps: Option<gst::Caps>,
}

/// El mejor modo a 30 fps que no pase de 1080p: más resolución primero y, a
/// igual resolución, MJPEG (en crudo, las webcams USB suelen ir a pocos fps).
/// Sin esto la cámara da su máximo (p. ej. 2592×1944 a 15 fps).
fn best_mode(caps: &gst::Caps) -> Option<String> {
    const SIZES: [(u32, u32); 4] = [(1920, 1080), (1280, 720), (960, 540), (640, 480)];
    SIZES.iter().flat_map(|(w, h)| {
        ["image/jpeg", "video/x-raw"].map(|format| format!("{format},width={w},height={h},framerate=30/1"))
    })
    .find(|mode| mode.parse::<gst::Caps>().is_ok_and(|wanted| caps.can_intersect(&wanted)))
}

/// Cámaras con imagen en color. Se saltan las de infrarrojos (sólo gris), que
/// muchos portátiles tienen para el reconocimiento facial.
pub fn list() -> Vec<CameraDevice> {
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    if monitor.start().is_err() {
        return Vec::new();
    }
    let mut cameras: Vec<CameraDevice> = monitor
        .devices()
        .into_iter()
        .filter(|device| device.caps().is_some_and(|caps| caps.iter().any(is_color)))
        .filter_map(|device| {
            let props = device.properties()?;
            let path = props.get::<String>("api.v4l2.path").or_else(|_| props.get::<String>("device.path")).ok()?;
            let name = device.display_name().replace(" (V4L2)", "");
            let mode = device.caps().and_then(|caps| best_mode(&caps));
            Some(CameraDevice { path, name, mode, caps: device.caps() })
        })
        .collect();
    monitor.stop();
    // PipeWire y V4L2 pueden anunciar la misma cámara dos veces.
    cameras.sort_by(|a, b| a.path.cmp(&b.path));
    cameras.dedup_by(|a, b| a.path == b.path);
    cameras
}

/// Resoluciones y fps de la cámara `path` (vacío: la primera), y el modo que usa.
pub fn modes(path: &str) -> CameraModes {
    let Some(camera) = list().into_iter().find(|c| path.is_empty() || c.path == path) else {
        return CameraModes::default();
    };
    let active = camera.mode.as_deref().and_then(|mode| mode.parse::<gst::Caps>().ok()).and_then(|caps| {
        let caps = caps.structure(0)?;
        let fps = caps.get::<gst::Fraction>("framerate").ok().map(to_fps);
        Some((caps.get::<i32>("width").ok()? as u32, caps.get::<i32>("height").ok()? as u32, fps))
    });
    CameraModes { modes: camera.caps.map(|caps| group_modes(&caps)).unwrap_or_default(), active }
}

fn to_fps(rate: gst::Fraction) -> f64 {
    f64::from(rate.numer()) / f64::from(rate.denom().max(1))
}

/// Los caps de la cámara (una estructura por formato y tamaño), por resolución.
fn group_modes(caps: &gst::Caps) -> Vec<CameraMode> {
    let mut modes: Vec<CameraMode> = Vec::new();
    for s in caps.iter().filter(|s| is_color(s)) {
        let (Ok(width), Ok(height)) = (s.get::<i32>("width"), s.get::<i32>("height")) else { continue };
        let (width, height) = (width as u32, height as u32);
        let rates: Vec<(f64, f64)> = if let Ok(rate) = s.get::<gst::Fraction>("framerate") {
            vec![(to_fps(rate), to_fps(rate))]
        } else if let Ok(list) = s.get::<gst::List>("framerate") {
            list.iter().filter_map(|v| v.get::<gst::Fraction>().ok()).map(|r| (to_fps(r), to_fps(r))).collect()
        } else if let Ok(range) = s.get::<gst::FractionRange>("framerate") {
            vec![(to_fps(range.min()), to_fps(range.max()))]
        } else {
            Vec::new()
        };
        let format = match s.name().as_str() {
            "image/jpeg" => "MJPEG",
            _ => s.get::<&str>("format").unwrap_or("RAW"),
        };
        let index = modes.iter().position(|m| (m.width, m.height) == (width, height)).unwrap_or_else(|| {
            modes.push(CameraMode { width, height, rates: Vec::new(), pixel_formats: Vec::new() });
            modes.len() - 1
        });
        let mode = &mut modes[index];
        for rate in rates {
            if !mode.rates.iter().any(|r| (r.0 - rate.0).abs() < 0.01 && (r.1 - rate.1).abs() < 0.01) {
                mode.rates.push(rate);
            }
        }
        if !mode.pixel_formats.iter().any(|f| f == format) {
            mode.pixel_formats.push(format.to_string());
        }
    }
    for mode in &mut modes {
        mode.rates.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.total_cmp(&a.0)));
    }
    modes.sort_by_key(|m| std::cmp::Reverse((u64::from(m.width) * u64::from(m.height), m.width)));
    modes
}

fn is_color(caps: &gst::StructureRef) -> bool {
    match caps.name().as_str() {
        "image/jpeg" => true,
        "video/x-raw" => caps.get::<&str>("format").map_or(true, |f| !f.starts_with("GRAY")),
        _ => false,
    }
}

pub struct CameraCapture {
    pipeline: gst::Pipeline,
    latest: Arc<Mutex<Option<Frame>>>,
    pub frames: Arc<AtomicU64>,
}

impl CameraCapture {
    /// Abre la cámara en `mode` (caps de `best_mode`) o en el que ella elija.
    pub fn start(path: &str, mode: Option<&str>) -> Result<Self> {
        gst::init().context("no se pudo iniciar GStreamer")?;
        let filter = mode.map(|m| format!("{m} ! ")).unwrap_or_default();
        let description = format!(
            "v4l2src device=\"{path}\" ! {filter}decodebin ! videoconvertscale n-threads=2 ! \
             video/x-raw,format=BGRA,pixel-aspect-ratio=1/1 ! \
             appsink name=sink sync=false max-buffers=1 drop=true",
            path = path.replace('"', ""),
        );
        let pipeline = gst::parse::launch(&description)
            .context("no se pudo montar el pipeline de la cámara")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("el pipeline de la cámara no es un gst::Pipeline"))?;
        let appsink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("falta appsink"))?;
        let latest: Arc<Mutex<Option<Frame>>> = Arc::default();
        let frames = Arc::new(AtomicU64::new(0));
        let (slot, counter) = (latest.clone(), frames.clone());
        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |appsink| {
                    let sample = appsink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let info = sample.caps().and_then(|caps| gstreamer_video::VideoInfo::from_caps(caps).ok());
                    let (Some(info), Some(buffer)) = (info, sample.buffer()) else { return Ok(gst::FlowSuccess::Ok) };
                    let Ok(map) = buffer.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
                    let (w, h, stride) = (info.width() as usize, info.height() as usize, info.stride()[0] as usize);
                    let data = map.as_slice();
                    if data.len() < stride * h {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let bgra = if stride == w * 4 {
                        data[..w * h * 4].to_vec()
                    } else {
                        data.chunks(stride).take(h).flat_map(|row| &row[..w * 4]).copied().collect()
                    };
                    *slot.lock() = Some(Frame { width: w, height: h, bgra: Arc::new(bgra) });
                    counter.fetch_add(1, Ordering::Relaxed);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        super::capture::log_errors(&pipeline, format!("Cámara {path}"));
        pipeline.set_state(gst::State::Playing).context("la cámara no arranca")?;
        log::info!("Cámara abierta: {path} ({})", mode.unwrap_or("modo por defecto"));
        Ok(Self { pipeline, latest, frames })
    }

    pub fn latest(&self) -> Option<Frame> {
        self.latest.lock().clone()
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn groups_modes_by_size() {
        gstreamer::init().unwrap();
        let caps: gstreamer::Caps = "image/jpeg,width=1280,height=720,framerate={(fraction)30/1,(fraction)60/1}; \
             video/x-raw,format=YUY2,width=1280,height=720,framerate=10/1; \
             video/x-raw,format=GRAY8,width=640,height=360,framerate=15/1; \
             image/jpeg,width=1920,height=1080,framerate=30/1"
            .parse()
            .unwrap();
        let modes = super::group_modes(&caps);
        let sizes: Vec<_> = modes.iter().map(|m| (m.width, m.height)).collect();
        assert_eq!(sizes, [(1920, 1080), (1280, 720)], "de mayor a menor y sin infrarrojos");
        assert_eq!(modes[1].rates, [(60., 60.), (30., 30.), (10., 10.)]);
        assert_eq!(modes[1].pixel_formats, ["MJPEG", "YUY2"]);
    }

    /// Con la cámara de verdad: lista y abre la primera 3 s. Sólo cuenta
    /// fotogramas y mira el tamaño; no guarda ninguna imagen.
    #[test]
    #[ignore = "enciende la cámara"]
    fn opens_the_first_camera() {
        let cameras = super::list();
        for c in &cameras {
            eprintln!("cámara: {} · {}", c.path, c.name);
        }
        let first = cameras.first().expect("ninguna cámara en color");
        eprintln!("modo: {:?}", first.mode);
        let capture = super::CameraCapture::start(&first.path, first.mode.as_deref()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let warm = capture.frames.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_secs(3));
        let frames = capture.frames.load(std::sync::atomic::Ordering::Relaxed) - warm;
        let frame = capture.latest().expect("sin fotogramas");
        eprintln!("{frames} fotogramas en 3 s (tras 1 s de arranque) · {}×{}", frame.width, frame.height);
        assert!(frames >= 30, "sólo {frames} fotogramas");
        eprintln!("≈ {:.1} fps", frames as f64 / 3.0);
        assert_eq!(frame.bgra.len(), frame.width * frame.height * 4);
    }
}
