//! Captura de pantalla en Linux: portal ScreenCast (xdg-desktop-portal) + PipeWire.
//!
//! En Wayland una app no puede leer la pantalla por su cuenta: pide al portal
//! una sesión y el sistema enseña su diálogo para elegir pantalla o ventana.
//! El portal devuelve un nodo de PipeWire y un descriptor para conectarse a él;
//! `pipewiresrc` recibe los fotogramas y GStreamer los deja en BGRA al tamaño
//! del lienzo (proporción conservada, con bandas si hace falta).
//!
//! La elección se recuerda con el «restore token» del portal (se guarda junto a
//! la configuración): la siguiente vez no vuelve a salir el diálogo.

use anyhow::{Context, Result, anyhow};
use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use parking_lot::Mutex;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Último fotograma recibido, en BGRA y ya al tamaño pedido.
#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub bgra: Arc<Vec<u8>>,
}

pub struct ScreenCapture {
    pipeline: gst::Pipeline,
    latest: Arc<Mutex<Option<Frame>>>,
    pub frames: Arc<AtomicU64>,
    /// La sesión del portal y el descriptor de PipeWire viven tanto como la captura.
    _session: ashpd::desktop::Session<Screencast>,
    _fd: OwnedFd,
}

impl ScreenCapture {
    /// Abre la captura. Bloquea mientras el usuario responde al diálogo del
    /// sistema (si no hay una elección recordada): llamar fuera de la UI.
    pub fn start(show_cursor: bool, width: u32, height: u32) -> Result<Self> {
        gst::init().context("GStreamer no arranca")?;
        let token = std::fs::read_to_string(token_path()).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let (session, node, fd, new_token) = futures_lite::future::block_on(open_portal(show_cursor, token.as_deref()))?;
        if let Some(new_token) = new_token
            && let Err(e) = save_token(&new_token)
        {
            log::warn!("No se pudo recordar la pantalla elegida: {e}");
        }
        let description = format!(
            "pipewiresrc name=src fd={fd} path={node} do-timestamp=true keepalive-time=1000 always-copy=true ! \
             videoconvertscale add-borders=true n-threads=2 ! \
             video/x-raw,format=BGRA,width={width},height={height},pixel-aspect-ratio=1/1 ! \
             appsink name=sink sync=false max-buffers=1 drop=true",
            fd = fd.as_raw_fd(),
        );
        let pipeline = gst::parse::launch(&description)
            .context("no se pudo montar el pipeline de captura")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("el pipeline de captura no es un gst::Pipeline"))?;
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
                    let Some(buffer) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                    let Ok(map) = buffer.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
                    let data = map.as_slice();
                    if data.len() >= width as usize * height as usize * 4 {
                        *slot.lock() = Some(Frame {
                            width: width as usize,
                            height: height as usize,
                            bgra: Arc::new(data[..width as usize * height as usize * 4].to_vec()),
                        });
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        log_errors(&pipeline, "Captura de pantalla");
        pipeline.set_state(gst::State::Playing).context("la captura de pantalla no arranca")?;
        log::info!("Captura de pantalla: nodo PipeWire {node} → {width}×{height}");
        Ok(Self { pipeline, latest, frames, _session: session, _fd: fd })
    }

    pub fn latest(&self) -> Option<Frame> {
        self.latest.lock().clone()
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        let _ = futures_lite::future::block_on(self._session.close());
        log::info!("Captura de pantalla cerrada");
    }
}

/// Sesión del portal: devuelve la sesión, el nodo de PipeWire, su descriptor y
/// el token para no volver a preguntar.
async fn open_portal(
    show_cursor: bool,
    token: Option<&str>,
) -> Result<(ashpd::desktop::Session<Screencast>, u32, OwnedFd, Option<String>)> {
    let proxy = Screencast::new().await.context("no hay portal de captura (xdg-desktop-portal)")?;
    let session = proxy.create_session(Default::default()).await.context("el portal no abrió la sesión")?;
    let cursor = if show_cursor { CursorMode::Embedded } else { CursorMode::Hidden };
    let options = SelectSourcesOptions::default()
        .set_cursor_mode(cursor)
        .set_sources(SourceType::Monitor | SourceType::Window)
        .set_multiple(false)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token);
    proxy.select_sources(&session, options).await.context("el portal rechazó la selección")?;
    let streams = proxy
        .start(&session, None, Default::default())
        .await
        .context("el portal no empezó la captura")?
        .response()
        .context("captura cancelada en el diálogo del sistema")?;
    let stream = streams.streams().first().ok_or_else(|| anyhow!("el portal no devolvió ninguna pantalla"))?;
    let node = stream.pipe_wire_node_id();
    let new_token = streams.restore_token().map(str::to_string);
    let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.context("PipeWire no responde")?;
    Ok((session, node, fd, new_token))
}

fn save_token(token: &str) -> std::io::Result<()> {
    let path = token_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, token)
}

fn token_path() -> PathBuf {
    let config = crate::config::Config::path();
    config.parent().map(|dir| dir.join("screencast-token")).unwrap_or_else(|| PathBuf::from("screencast-token"))
}

/// Registra los errores del pipeline hasta que se para (`label` lo identifica).
pub(super) fn log_errors(pipeline: &gst::Pipeline, label: impl Into<String>) {
    let label = label.into();
    let Some(bus) = pipeline.bus() else { return };
    let _ = std::thread::Builder::new().name("joelive-capture-bus".into()).spawn(move || {
        use gst::MessageView;
        for msg in bus.iter_timed(gst::ClockTime::NONE) {
            match msg.view() {
                MessageView::Error(e) => log::error!("{label}: {} ({:?})", e.error(), e.debug()),
                MessageView::StateChanged(change) if change.current() == gst::State::Null => {
                    if change.src().is_some_and(|s| s.type_() == gst::Pipeline::static_type()) {
                        break;
                    }
                }
                _ => {}
            }
        }
    });
}
