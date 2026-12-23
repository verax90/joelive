//! Núcleo del motor en Linux.
//!
//! Misma API que `src/engine/core.rs` (macOS). Un hilo compone el lienzo
//! principal (compositor provisional en CPU) mientras se ve el preview o se
//! emite; en directo lo codifica en H.264 por VA-API y lo reparte a los
//! destinos RTMP con el `Broadcaster` de Midulive. La pantalla llega del portal
//! de Wayland por PipeWire (`capture.rs`); el micro y el audio del sistema, de
//! PipeWire, y se mezclan y codifican en AAC con el mezclador de Midulive.
//! El mismo codificador alimenta la emisión y la grabación en MP4 (el escritor
//! de Midulive) a través de un `Hub`. Todavía sin lienzo vertical ni Enhanced
//! Broadcasting.

use super::video::VideoPlayer;
use super::audio::Mixer;
use super::camera::CameraCapture;
use super::capture::{Frame, ScreenCapture};
use super::devices::AudioCapture;
use super::compositor;
use super::gpu_compositor::{Composed, GpuCompositor, Want};
use super::enhanced::EnhancedState;
use super::flv::{self, StreamInfo};
use super::gpu::{EncoderStatus, GpuSampler, GpuStats, Renderer};
use super::flv::MediaPacket;
use super::output::{BroadcastOptions, Broadcaster, DestState, Headers, OutputWorkers};
use super::recorder::Recorder;
use super::sys::PixelBuffer;
use super::video_encoder::{KeyframeRequester, VideoEncoder, VideoEncoderConfig};
use crate::config::{AudioSettings, Canvas, Config, Destination, Scene, SourceKind, TransitionKind, TransitionSettings, VideoSettings};
use crate::i18n::tr;
use anyhow::{Result, bail};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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

/// Reparte lo codificado (vídeo y audio) a la emisión y a la grabación.
#[derive(Default)]
struct Hub {
    headers: Mutex<Headers>,
    broadcaster: RwLock<Option<Broadcaster>>,
    recorder: RwLock<Option<Recorder>>,
}

impl Hub {
    fn push(&self, pkt: &MediaPacket) {
        if pkt.header {
            self.headers.lock().update(pkt);
        }
        if let Some(b) = self.broadcaster.read().as_ref() {
            b.push(pkt);
        }
        // El grabador sólo toma la pista 0 (48 kHz), no la de 44,1 kHz.
        if let Some(r) = self.recorder.read().as_ref() {
            r.push(pkt);
        }
    }

    fn idle(&self) -> bool {
        self.broadcaster.read().is_none() && self.recorder.read().is_none()
    }

    /// Tras instalar un reparto o una grabación con una copia de las cabeceras,
    /// le pasa las que llegaron entre la copia y la instalación.
    fn sync_headers(&self) {
        let headers = self.headers.lock().clone();
        if let Some(b) = self.broadcaster.read().as_ref() {
            b.adopt_headers(&headers);
        }
        if let Some(r) = self.recorder.read().as_ref() {
            for pkt in headers.video.iter().chain(&headers.audio) {
                r.push(pkt);
            }
        }
    }
}

/// Cambio de escena en curso: la saliente se funde con la entrante.
struct Transition {
    from: Arc<Scene>,
    start: Instant,
    duration: Duration,
    kind: TransitionKind,
}

/// El codificador en marcha (mientras se emite o se graba) y su reparto.
struct Session {
    started: Instant,
    encoder: Arc<VideoEncoder>,
    hub: Arc<Hub>,
    info: StreamInfo,
    request_keyframe: KeyframeRequester,
}

/// La captura de pantalla: una sola sesión del portal para todas las fuentes
/// de pantalla (en Wayland la pantalla concreta la elige el usuario).
#[derive(Default)]
struct Screen {
    capture: Option<Arc<ScreenCapture>>,
    /// Abriéndose (el diálogo del sistema puede estar esperando respuesta).
    opening: bool,
    /// El usuario canceló o el portal falló: no se vuelve a preguntar hasta
    /// que cambie la escena.
    failed: bool,
}

/// Micro y audio del sistema abiertos (el micro, con el dispositivo pedido).
/// Una cámara de la escena: abriéndose (en otro hilo), abierta o sin poder abrirse.
enum CameraSlot {
    Opening,
    Open(Arc<CameraCapture>),
    Failed,
}

/// Lo último de cada captura, para componer un fotograma.
#[derive(Default)]
pub struct Frames {
    pub screen: Option<Frame>,
    /// Por id de cámara (ruta del dispositivo; vacío = la primera).
    pub cameras: HashMap<String, Frame>,
    /// Vídeos, por id de fuente.
    pub videos: HashMap<u64, Frame>,
    /// Las mismas cámaras sin el fondo, si alguna fuente lo pide.
    pub cutouts: HashMap<String, Frame>,
    /// El mensaje del chat que se pinta en las fuentes «Chat individual».
    pub chat: Option<ShownChat>,
    /// La alerta que se pinta en las fuentes «Alertas de Twitch».
    pub alert: Option<Shown<crate::config::TwitchAlert>>,
    /// Los últimos mensajes del chat, para las fuentes «Chat».
    pub messages: Arc<Vec<crate::config::ChatMessage>>,
    /// Se está emitiendo o grabando: los mensajes de ejemplo no salen.
    pub live: bool,
}

/// Un mensaje del chat o una alerta en pantalla, y su momento de la animación.
pub struct Shown<T> {
    pub message: Arc<T>,
    pub pose: ChatPose,
    /// El actual (no uno que se está yendo): sobre él va la X de la interfaz.
    pub current: bool,
}

pub type ShownChat = Shown<crate::config::ChatHighlight>;

/// Lo que se muestra de uno en uno con su animación: su `key` dice si es otro.
trait Keyed: PartialEq {
    fn key(&self) -> u64;
}

impl Keyed for crate::config::ChatHighlight {
    fn key(&self) -> u64 {
        self.key
    }
}

impl Keyed for crate::config::TwitchAlert {
    fn key(&self) -> u64 {
        self.key
    }
}

/// Lo que tarda en entrar un mensaje del chat y en irse (los de Midulive).
const CHAT_ENTRANCE: Duration = Duration::from_millis(700);
const CHAT_EXIT: Duration = Duration::from_millis(300);

/// Momento de la animación de un mensaje: cuánto le falta por subir (de 1,
/// abajo del todo, a 0, en su sitio) y su opacidad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatPose {
    pub drop: f32,
    pub opacity: f32,
}

impl ChatPose {
    const RESTED: Self = Self { drop: 0.0, opacity: 1.0 };

    /// Sube como un muelle sin rebote y aparece del todo en el primer tercio.
    fn entering(elapsed: Duration) -> Self {
        const STIFFNESS: f32 = 8.0;
        let t = elapsed.as_secs_f32() / CHAT_ENTRANCE.as_secs_f32();
        if t >= 1.0 {
            return Self::RESTED;
        }
        let spring = |t: f32| (1.0 + STIFFNESS * t) * (-STIFFNESS * t).exp();
        Self { drop: (spring(t) - spring(1.0)) / (1.0 - spring(1.0)), opacity: ease(t * 3.0) }
    }

    /// Baja y se desvanece desde donde estuviera; `None` cuando ya se ha ido.
    fn leaving(self, elapsed: Duration) -> Option<Self> {
        let t = elapsed.as_secs_f32() / CHAT_EXIT.as_secs_f32();
        (t < 1.0).then(|| Self { drop: self.drop + (1.0 - self.drop) * t * t, opacity: self.opacity * (1.0 - ease(t)) })
    }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// El mensaje del chat destacado (o la alerta): el actual (desde cuándo
/// entra) y el que se va.
struct Spotlight<T> {
    current: Option<Arc<T>>,
    since: Option<Instant>,
    leaving: Option<(Arc<T>, Instant, ChatPose)>,
}

impl<T> Default for Spotlight<T> {
    fn default() -> Self {
        Self { current: None, since: None, leaving: None }
    }
}

type ChatState = Spotlight<crate::config::ChatHighlight>;

impl<T: Keyed> Spotlight<T> {
    fn entrance(&self, now: Instant) -> ChatPose {
        self.since.map_or(ChatPose::RESTED, |since| ChatPose::entering(now.saturating_duration_since(since)))
    }

    /// Cambia el mensaje. Si es otro, el anterior se va y el nuevo entra cuando
    /// deja el sitio; si es el mismo (p. ej. llega su avatar), no se anima.
    fn set(&mut self, chat: Option<Arc<T>>, now: Instant) {
        let same_message = matches!((&self.current, &chat), (Some(old), Some(new)) if old.key() == new.key());
        if self.current != chat && !same_message {
            let pose = self.entrance(now);
            if let Some(old) = self.current.take().filter(|_| pose.opacity > 0.0) {
                self.leaving = Some((old, now, pose));
            }
            let free = self.leaving.as_ref().map_or(now, |(_, since, _)| now.max(*since + CHAT_EXIT));
            self.since = chat.is_some().then_some(free);
        }
        self.current = chat;
    }

    /// El que toca pintar: el que se está yendo o, en cuanto deja el sitio, el actual.
    fn shown(&self, now: Instant) -> Option<Shown<T>> {
        if let Some((message, since, from)) = &self.leaving
            && let Some(pose) = from.leaving(now.saturating_duration_since(*since))
        {
            return Some(Shown { message: message.clone(), pose, current: false });
        }
        let message = self.current.clone()?;
        if self.since.is_some_and(|since| now < since) {
            return None;
        }
        Some(Shown { message, pose: self.entrance(now), current: true })
    }
}

#[derive(Default)]
struct AudioSessions {
    mic: Option<(Option<String>, AudioCapture)>,
    system: Option<AudioCapture>,
}

/// Sin preview pintado en este tiempo (ventana oculta) se deja de componer.
const PREVIEW_IDLE: Duration = Duration::from_millis(1500);
/// Con la imagen quieta, cada cuánto se avisa a la ventana: así repinta y se
/// sabe que sigue a la vista. Bastante menos que `PREVIEW_IDLE`.
const PREVIEW_BEAT: Duration = Duration::from_millis(500);

struct Inner {
    mixer: Arc<Mixer>,
    chat_messages: Mutex<Arc<Vec<crate::config::ChatMessage>>>,
    chat: Mutex<ChatState>,
    alert: Mutex<Spotlight<crate::config::TwitchAlert>>,
    /// Dónde ha quedado el mensaje actual en el lienzo (para la X de la interfaz).
    chat_rect: Mutex<Option<(f32, f32, f32, f32)>>,
    /// Tamaño nativo de cada fuente con imagen (ver `native_size`).
    native_sizes: Mutex<HashMap<u64, (f32, f32)>>,
    gpu: Mutex<GpuSampler>,
    usage: Mutex<super::usage::UsageSampler>,
    scene: Mutex<Arc<Scene>>,
    transition: Mutex<TransitionSettings>,
    active_transition: Mutex<Option<Transition>>,
    video: Mutex<VideoSettings>,
    preview: Mutex<Option<PixelBuffer>>,
    preview_tx: async_channel::Sender<()>,
    /// A qué tamaño (píxeles de pantalla) lo pinta la ventana; sin él, entero.
    preview_size: Mutex<Option<(u32, u32)>>,
    session: Mutex<Option<Session>>,
    stream_started: Mutex<Option<Instant>>,
    record_started: Mutex<Option<Instant>>,
    last_record_path: Mutex<Option<PathBuf>>,
    last_record_error: Mutex<Arc<Mutex<Option<String>>>>,
    output_workers: OutputWorkers,
    render_fps_x100: AtomicU32,
    frames_lagged: AtomicU64,
    screen: Mutex<Screen>,
    cameras: Mutex<HashMap<String, CameraSlot>>,
    /// Vídeos de la escena, por id de fuente. `None`: no se pudo abrir (con su ruta).
    videos: Mutex<HashMap<u64, (String, Option<VideoPlayer>)>>,
    /// Recorte de la persona de las cámaras con «Quitar el fondo», por id.
    cutouts: Mutex<HashMap<String, super::segment::Cutter>>,
    audio: Mutex<AudioSessions>,
    sounds: super::sounds::Sounds,
    /// Con qué se compone (lo actualiza el hilo de render).
    renderer: Mutex<Renderer>,
    preview_seen_ns: AtomicU64,
    running: AtomicBool,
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
            chat: Mutex::default(),
            alert: Mutex::default(),
            sounds: Default::default(),
            chat_rect: Mutex::default(),
            native_sizes: Mutex::default(),
            gpu: Mutex::default(),
            usage: Mutex::default(),
            scene: Mutex::new(Arc::new(config.active_scene().clone())),
            transition: Mutex::new(config.transition),
            active_transition: Mutex::default(),
            video: Mutex::new(config.video.clone()),
            preview: Mutex::default(),
            preview_tx: tx,
            preview_size: Mutex::default(),
            session: Mutex::default(),
            stream_started: Mutex::default(),
            record_started: Mutex::default(),
            last_record_path: Mutex::default(),
            last_record_error: Mutex::default(),
            output_workers: OutputWorkers::default(),
            render_fps_x100: AtomicU32::new(0),
            frames_lagged: AtomicU64::new(0),
            screen: Mutex::default(),
            cameras: Mutex::default(),
            videos: Mutex::default(),
            cutouts: Mutex::default(),
            audio: Mutex::default(),
            renderer: Mutex::default(),
            preview_seen_ns: AtomicU64::new(0),
            running: AtomicBool::new(true),
        };
        log::info!("Motor de Linux: H.264 y AAC por GStreamer");
        let engine = Self { inner: Arc::new(inner) };
        engine.spawn_render();
        engine.sync_screen();
        engine.sync_cameras();
        engine.sync_videos();
        engine.apply_audio(&config.audio);
        (engine, rx)
    }

    pub fn mixer(&self) -> &Arc<Mixer> {
        &self.inner.mixer
    }

    pub fn set_chat_messages(&self, messages: Vec<crate::config::ChatMessage>) {
        *self.inner.chat_messages.lock() = Arc::new(messages);
    }

    /// ¿Se ve alguna fuente «Chat» en la escena?
    pub fn wants_chat_feed(&self) -> bool {
        self.inner.scene.lock().sources.iter().any(|s| s.visible && matches!(s.kind, SourceKind::ChatFeed(_)))
    }

    /// Sólo en macOS: aquí el portal captura lo que se ve.
    pub fn set_hide_notifications(&self, _on: bool) {}

    pub fn chat_messages(&self) -> Arc<Vec<crate::config::ChatMessage>> {
        self.inner.chat_messages.lock().clone()
    }

    /// Muestra (o quita) un mensaje del chat en las fuentes «Chat individual».
    pub fn set_chat_highlight(&self, chat: Option<crate::config::ChatHighlight>) {
        self.inner.chat.lock().set(chat.map(Arc::new), Instant::now());
        if self.inner.chat.lock().current.is_none() {
            *self.inner.chat_rect.lock() = None;
        }
    }

    /// Reproduce un sonido de la botonera: por los altavoces y en el directo.
    pub fn play_sound(&self, path: &str, volume: f32) -> Result<()> {
        // Con el audio del sistema capturado, ya entra por ahí.
        let to_mix = self.inner.audio.lock().system.is_none();
        self.inner.sounds.play(path, volume, &self.inner.mixer, to_mix)
    }

    /// Para todos los sonidos de la botonera.
    pub fn stop_sounds(&self) {
        self.inner.sounds.stop_all();
    }

    /// Muestra (o quita) una alerta en las fuentes «Alertas de Twitch».
    pub fn set_twitch_alert(&self, alert: Option<crate::config::TwitchAlert>) {
        self.inner.alert.lock().set(alert.map(Arc::new), Instant::now());
    }

    pub fn set_scene(&self, scene: &Scene) {
        {
            let next = Arc::new(scene.clone());
            let mut current = self.inner.scene.lock();
            if current.id != next.id {
                let settings = *self.inner.transition.lock();
                let duration = settings.duration();
                *self.inner.active_transition.lock() = (!duration.is_zero()).then(|| Transition {
                    from: current.clone(),
                    start: Instant::now(),
                    duration,
                    kind: settings.kind,
                });
            }
            *current = next;
        }
        self.inner.screen.lock().failed = false;
        self.sync_screen();
        self.inner.cameras.lock().retain(|_, slot| !matches!(slot, CameraSlot::Failed));
        self.sync_cameras();
        self.sync_videos();
    }

    /// Reproduce los vídeos que se ven (en la escena o en la que sale de una
    /// transición) y para los demás.
    fn sync_videos(&self) {
        let scene = self.inner.scene.lock().clone();
        let from = self.inner.active_transition.lock().as_ref().map(|t| t.from.clone());
        let mut wanted: HashMap<u64, (String, bool, bool)> = HashMap::new();
        for source in from.iter().chain([&scene]).flat_map(|scene| &scene.sources).filter(|s| s.visible) {
            if let SourceKind::Video { path, looping, muted } = &source.kind {
                wanted.insert(source.id, (path.clone(), *looping, *muted));
            }
        }
        let mut videos = self.inner.videos.lock();
        videos.retain(|id, (path, _)| wanted.get(id).is_some_and(|(p, ..)| p == path));
        for (id, (path, looping, muted)) in wanted {
            match videos.get(&id) {
                Some((_, Some(player))) => player.set_options(looping, muted),
                Some((_, None)) => {}
                None => {
                    let player = VideoPlayer::start(&path, looping, muted, &self.inner.mixer)
                        .inspect_err(|e| log::warn!("Sin vídeo: {e:#}"))
                        .ok();
                    videos.insert(id, (path, player));
                }
            }
        }
    }

    /// Abre las cámaras que se ven (en la escena o en la que sale de una
    /// transición) y cierra las demás. Abrir una cámara tarda: otro hilo.
    fn sync_cameras(&self) {
        let scene = self.inner.scene.lock().clone();
        let from = self.inner.active_transition.lock().as_ref().map(|t| t.from.clone());
        let wanted: std::collections::HashSet<String> = std::iter::once(&scene)
            .chain(from.as_ref())
            .flat_map(|scene| scene.sources.iter())
            .filter(|s| s.visible)
            .filter_map(|s| match &s.kind {
                SourceKind::Camera { device_id } => Some(device_id.clone()),
                _ => None,
            })
            .collect();
        let cut: std::collections::HashSet<String> = std::iter::once(&scene)
            .chain(from.as_ref())
            .flat_map(|scene| scene.sources.iter())
            .filter(|s| s.visible && s.effects.remove_background)
            .filter_map(|s| match &s.kind {
                SourceKind::Camera { device_id } => Some(device_id.clone()),
                _ => None,
            })
            .collect();
        {
            let mut cutouts = self.inner.cutouts.lock();
            cutouts.retain(|id, _| cut.contains(id));
            for id in cut {
                if cutouts.contains_key(&id) {
                    continue;
                }
                let inner = Arc::downgrade(&self.inner);
                let camera = id.clone();
                let source = move || match inner.upgrade()?.cameras.lock().get(&camera)? {
                    CameraSlot::Open(c) => c.latest(),
                    _ => None,
                };
                match super::segment::Cutter::start("camera", source) {
                    Ok(cutter) => {
                        cutouts.insert(id, cutter);
                    }
                    Err(e) => log::error!("No se pudo quitar el fondo de {id:?}: {e:#}"),
                }
            }
        }
        let mut cameras = self.inner.cameras.lock();
        cameras.retain(|id, _| {
            let keep = wanted.contains(id);
            if !keep {
                log::info!("Cámara {id:?} fuera de la escena: se cierra");
            }
            keep
        });
        for id in wanted {
            if cameras.contains_key(&id) {
                continue;
            }
            cameras.insert(id.clone(), CameraSlot::Opening);
            let inner = Arc::downgrade(&self.inner);
            let opening = id.clone();
            let spawned = std::thread::Builder::new().name("joelive-camera-open".into()).spawn(move || {
                let id = opening;
                // Sin dispositivo elegido, la primera cámara en color.
                let cameras = super::camera::list();
                let device = cameras.iter().find(|c| id.is_empty() || c.path == id);
                let result = match device {
                    Some(c) => CameraCapture::start(&c.path, c.mode.as_deref()),
                    // No está en la lista (otro tipo de dispositivo): se intenta igual.
                    None if !id.is_empty() => CameraCapture::start(&id, None),
                    None => Err(anyhow::anyhow!("no hay cámaras")),
                };
                let Some(inner) = inner.upgrade() else { return };
                let mut cameras = inner.cameras.lock();
                // Si mientras tanto salió de la escena, se descarta.
                if let Some(slot) = cameras.get_mut(&id).filter(|s| matches!(s, CameraSlot::Opening)) {
                    *slot = match result {
                        Ok(capture) => CameraSlot::Open(Arc::new(capture)),
                        Err(e) => {
                            log::warn!("Sin cámara {id:?}: {e:#}");
                            CameraSlot::Failed
                        }
                    };
                }
            });
            if let Err(e) = spawned {
                log::error!("No se pudo abrir la cámara: {e}");
                cameras.insert(id, CameraSlot::Failed);
            }
        }
    }

    /// Abre la captura de pantalla si la escena tiene una fuente de pantalla
    /// visible, y la cierra si ya no. Abrirla puede esperar al diálogo del
    /// sistema: se hace en otro hilo.
    fn sync_screen(&self) {
        let scene = self.inner.scene.lock().clone();
        let wanted = scene.sources.iter().find(|s| {
            s.visible && matches!(s.kind, SourceKind::Display { .. } | SourceKind::Window { .. })
        });
        let mut screen = self.inner.screen.lock();
        let Some(source) = wanted else {
            if screen.capture.take().is_some() {
                log::info!("Ninguna fuente de pantalla a la vista: se cierra la captura");
            }
            return;
        };
        if screen.capture.is_some() || screen.opening || screen.failed {
            return;
        }
        screen.opening = true;
        let show_cursor = match source.kind {
            SourceKind::Display { show_cursor, .. } => show_cursor,
            _ => true,
        };
        let video = self.inner.video.lock().clone();
        let inner = Arc::downgrade(&self.inner);
        let spawned = std::thread::Builder::new().name("joelive-screen-open".into()).spawn(move || {
            let result = ScreenCapture::start(show_cursor, video.width, video.height);
            let Some(inner) = inner.upgrade() else { return };
            let mut screen = inner.screen.lock();
            screen.opening = false;
            match result {
                Ok(capture) => screen.capture = Some(Arc::new(capture)),
                Err(e) => {
                    log::warn!("Sin captura de pantalla: {e:#}");
                    screen.failed = true;
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("No se pudo abrir la captura de pantalla: {e}");
            screen.opening = false;
        }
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

    pub fn set_transition(&self, transition: TransitionSettings) {
        *self.inner.transition.lock() = transition;
    }

    /// ¿Hay una transición en curso? (Para pruebas e interfaz.)
    pub fn in_transition(&self) -> bool {
        self.inner.active_transition.lock().is_some()
    }

    pub fn set_video(&self, video: &VideoSettings) {
        let resized = {
            let mut current = self.inner.video.lock();
            let resized = (current.width, current.height) != (video.width, video.height);
            *current = video.clone();
            resized
        };
        // La captura llega ya al tamaño del lienzo: con otro tamaño se reabre.
        if resized && self.inner.screen.lock().capture.take().is_some() {
            self.sync_screen();
        }
    }

    pub fn set_vertical(&self, _size: Option<(u32, u32)>) {}

    pub fn set_preview_canvases(&self, _canvases: &[Canvas]) {}

    pub fn restart_capture(&self, _kind: &SourceKind) {}

    pub fn apply_audio(&self, audio: &AudioSettings) {
        let mixer = &self.inner.mixer;
        mixer.mic.set_volume(audio.mic_volume);
        mixer.mic.set_muted(audio.mic_muted);
        mixer.mic.set_voice_processing(audio.voice_processing);
        mixer.system.set_volume(audio.system_volume);
        mixer.system.set_muted(audio.system_muted);
        let mut sessions = self.inner.audio.lock();
        let want_mic = audio.mic_enabled.then(|| audio.mic_device.clone());
        let have_mic = sessions.mic.as_ref().map(|(device, _)| device.clone());
        if want_mic != have_mic {
            sessions.mic = None;
            mixer.mic.clear();
            if let Some(device) = want_mic {
                match AudioCapture::microphone(device.as_deref(), mixer.mic.clone()) {
                    Ok(capture) => sessions.mic = Some((device, capture)),
                    Err(e) => log::warn!("Sin micrófono: {e:#}"),
                }
            }
        }
        if audio.system_enabled != sessions.system.is_some() {
            sessions.system = None;
            mixer.system.clear();
            if audio.system_enabled {
                match AudioCapture::system(mixer.system.clone()) {
                    Ok(capture) => sessions.system = Some(capture),
                    Err(e) => log::warn!("Sin audio del sistema: {e:#}"),
                }
            }
        }
    }

    pub fn check_audio_devices(&self) {}

    /// Los colores siempre tienen imagen; la pantalla y las cámaras, cuando ya
    /// llegan fotogramas.
    pub fn frame_health(&self, scene: &Scene) -> Vec<(u64, FrameHealth)> {
        let screen_ok = self.inner.screen.lock().capture.as_ref().is_some_and(|c| c.frames.load(Ordering::Relaxed) > 0);
        let cameras = self.inner.cameras.lock();
        let videos = self.inner.videos.lock();
        let health = |id: u64, kind: &SourceKind| match kind {
            SourceKind::Video { .. } => match videos.get(&id) {
                Some((_, Some(player))) if player.frames.load(Ordering::Relaxed) > 0 => FrameHealth::Ok,
                _ => FrameHealth::Missing,
            },
            SourceKind::Color { .. } => FrameHealth::Ok,
            SourceKind::Display { .. } | SourceKind::Window { .. } if screen_ok => FrameHealth::Ok,
            SourceKind::Camera { device_id } => match cameras.get(device_id) {
                Some(CameraSlot::Open(c)) if c.frames.load(Ordering::Relaxed) > 0 => FrameHealth::Ok,
                _ => FrameHealth::Missing,
            },
            _ => FrameHealth::Missing,
        };
        scene.sources.iter().map(|s| (s.id, health(s.id, &s.kind))).collect()
    }

    pub fn preview_frame(&self, canvas: Canvas) -> Option<PixelBuffer> {
        if canvas != Canvas::Main {
            return None;
        }
        self.inner.preview.lock().clone()
    }

    pub fn set_preview_size(&self, canvas: Canvas, width: u32, height: u32) {
        if canvas == Canvas::Main {
            *self.inner.preview_size.lock() = Some((width.max(64), height.max(64)));
        }
    }

    pub fn preview_seen(&self) {
        self.inner.preview_seen_ns.store(super::sys::now_ns().max(1), Ordering::Relaxed);
    }

    pub fn preview_visible(&self) -> bool {
        self.inner.preview_visible()
    }

    pub fn chat_rect(&self, canvas: Canvas) -> Option<(f32, f32, f32, f32)> {
        if canvas != Canvas::Main {
            return None;
        }
        *self.inner.chat_rect.lock()
    }

    /// Tamaño en píxeles de lo que muestra una fuente (pantalla, cámara,
    /// imagen, texto), una vez compuesta al menos una vez.
    pub fn native_size(&self, source_id: u64) -> Option<(f32, f32)> {
        self.inner.native_sizes.lock().get(&source_id).copied()
    }

    pub fn is_streaming(&self) -> bool {
        self.inner.stream_started.lock().is_some()
    }

    pub fn is_recording(&self) -> bool {
        self.inner.record_started.lock().is_some()
    }

    /// Arranca el codificador y el audio si no lo están (para emitir o grabar)
    /// e instala la salida con `install`. En una sesión nueva se instala antes
    /// de publicarla: el hilo de render no codifica nada hasta entonces, así
    /// que la salida recibe el primer keyframe (el driver iHD no deja forzar
    /// otro durante el primer GOP).
    fn with_session<R>(
        &self, config: &Config, install: impl FnOnce(&Arc<Hub>, &StreamInfo, &KeyframeRequester) -> Result<R>,
    ) -> Result<R> {
        let mut guard = self.inner.session.lock();
        if let Some(s) = guard.as_ref() {
            let result = install(&s.hub, &s.info, &s.request_keyframe);
            if result.is_ok() {
                (s.request_keyframe)(None, super::video_encoder::KeyframeNeed::Now);
            }
            return result;
        }
        let video = config.video.clone();
        *self.inner.video.lock() = video.clone();
        let info = StreamInfo {
            width: video.width,
            height: video.height,
            fps: video.fps,
            video_kbps: config.output.video_bitrate_kbps,
            audio_kbps: config.output.audio_bitrate_kbps,
            hevc: false,
        };
        let hub = Arc::new(Hub::default());
        hub.headers.lock().update(&flv::metadata_packet(&info));
        let to_hub = hub.clone();
        let encoder = VideoEncoder::start(
            &VideoEncoderConfig {
                width: video.width,
                height: video.height,
                fps: video.fps,
                bitrate_kbps: info.video_kbps,
                keyframe_interval_sec: config.output.keyframe_interval_sec,
            },
            Box::new(move |pkt| to_hub.push(&pkt)),
        )?;
        let weak = Arc::downgrade(&encoder);
        let request_keyframe: KeyframeRequester = Arc::new(move |_, need| {
            if let Some(encoder) = weak.upgrade() {
                encoder.request(need);
            }
        });
        // El audio marca el inicio: sus tiempos y los del vídeo cuentan desde aquí.
        let to_hub = hub.clone();
        let started = match self.inner.mixer.start_encoding(info.audio_kbps, Box::new(move |pkt| to_hub.push(&pkt))) {
            Ok(started) => started,
            Err(e) => {
                encoder.stop();
                return Err(e);
            }
        };
        match install(&hub, &info, &request_keyframe) {
            Ok(result) => {
                *guard = Some(Session { started, encoder, hub, info, request_keyframe });
                Ok(result)
            }
            Err(e) => {
                drop(guard);
                self.inner.mixer.stop_encoding();
                encoder.stop();
                Err(e)
            }
        }
    }

    /// Para el codificador y el audio si ya no hay emisión ni grabación.
    fn end_idle_session(&self) {
        let mut guard = self.inner.session.lock();
        if !guard.as_ref().is_some_and(|s| s.hub.idle()) {
            return;
        }
        let Some(session) = guard.take() else { return };
        drop(guard);
        self.inner.mixer.stop_encoding();
        session.encoder.stop();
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

        let workers = self.inner.output_workers.clone();
        let mixer = self.inner.mixer.clone();
        let (info_video, info_fps, size, audio_kbps) = self.with_session(config, |hub, info, request_keyframe| {
            let options = BroadcastOptions {
                hevc: false,
                auto_reconnect: config.output.auto_reconnect,
                max_reconnect_attempts: None,
                video_tracks: 1,
            };
            let headers = hub.headers.lock().clone();
            *hub.broadcaster.write() = Some(Broadcaster::start(workers, &main, options, headers, request_keyframe.clone()));
            hub.sync_headers();
            // Destinos que piden otra frecuencia (Instagram, 44,1 kHz): una codificación más.
            let mut rates: Vec<u32> = main.iter().map(|d| d.platform.audio_rate()).filter(|r| *r != 48_000).collect();
            rates.dedup();
            for rate in rates {
                let to_hub = hub.clone();
                if let Err(e) = mixer.add_rate(rate, info.audio_kbps, Box::new(move |pkt| to_hub.push(&pkt))) {
                    log::warn!("Sin audio a {rate} Hz: {e:#}");
                }
            }
            Ok((info.video_kbps, info.fps, (info.width, info.height), info.audio_kbps))
        })?;
        *self.inner.stream_started.lock() = Some(Instant::now());
        let names: Vec<&str> = main.iter().map(|d| d.name.as_str()).collect();
        log::info!(
            "Emisión iniciada: {} · {}×{}@{} · {} kbps · audio {} kbps",
            names.join(", "), size.0, size.1, info_fps, info_video, audio_kbps,
        );
        Ok(())
    }

    /// Hilo que compone el lienzo al ritmo de los fps mientras se ve el
    /// preview o se emite, y en directo lo manda al codificador.
    fn spawn_render(&self) {
        let weak = Arc::downgrade(&self.inner);
        let spawned = std::thread::Builder::new().name("joelive-render".into()).spawn(move || {
            // La GPU se abre la primera vez que hay que componer; sin ella, la CPU.
            let mut gpu: Option<GpuCompositor> = None;
            let mut gpu_tried = false;
            let mut gpu_errors = 0u32;
            let mut was_moving = false;
            let mut rendered = 0u32;
            let mut frame_count = 0u64;
            let mut last_beat = Instant::now();
            let mut window = Instant::now();
            loop {
                let Some(inner) = weak.upgrade() else { return };
                if !inner.running.load(Ordering::Acquire) {
                    return;
                }
                let session = inner.session.lock().as_ref().map(|s| (s.encoder.clone(), s.started));
                if session.is_none() && !inner.preview_visible() {
                    inner.render_fps_x100.store(0, Ordering::Relaxed);
                    drop(inner);
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let video = inner.video.lock().clone();
                // En modo ahorro el preview va a 30 fps como mucho.
                let eco = video.eco_preview && video.fps > 30;
                let fps = if eco && session.is_none() { 30 } else { video.fps.max(1) };
                frame_count += 1;
                let skip_preview = eco && session.is_some() && frame_count % 2 == 1;
                let (_, _, next) = super::sys::video_ticks(Instant::now(), fps);
                let scene = inner.scene.lock().clone();
                let frames = Frames {
                    screen: inner.screen.lock().capture.as_ref().and_then(|c| c.latest()),
                    cameras: inner
                        .cameras
                        .lock()
                        .iter()
                        .filter_map(|(id, slot)| match slot {
                            CameraSlot::Open(c) => Some((id.clone(), c.latest()?)),
                            _ => None,
                        })
                        .collect(),
                    videos: inner.videos.lock().iter().filter_map(|(id, (_, v))| Some((*id, v.as_ref()?.latest()?))).collect(),
                    cutouts: inner.cutouts.lock().iter().filter_map(|(id, c)| Some((id.clone(), c.latest()?))).collect(),
                    chat: inner.chat.lock().shown(Instant::now()),
                    // Las de prueba del editor no salen en un directo ni en una
                    // grabación (en Linux el preview es el mismo lienzo).
                    alert: inner.alert.lock().shown(Instant::now()).filter(|a| !a.message.test || session.is_none()),
                    messages: inner.chat_messages.lock().clone(),
                    live: session.is_some(),
                };
                let screen = frames.screen.as_ref();
                if !gpu_tried && std::env::var_os("JOELIVE_CPU_COMPOSITOR").is_some() {
                    log::info!("JOELIVE_CPU_COMPOSITOR: se compone en la CPU");
                    gpu_tried = true;
                }
                if !gpu_tried {
                    gpu_tried = true;
                    match GpuCompositor::new() {
                        Ok(g) => {
                            *inner.renderer.lock() = Renderer::Metal { name: format!("{} (Vulkan)", g.adapter), registry_id: 0 };
                            gpu = Some(g);
                        }
                        Err(e) => {
                            log::warn!("Sin compositor en la GPU, se compone en la CPU: {e:#}");
                            *inner.renderer.lock() = Renderer::Failed;
                        }
                    }
                }
                let transition = inner.transition_progress();
                // Al acabar una transición se cierra lo que sólo usaba la escena anterior.
                if was_moving && transition.is_none() {
                    let engine = Engine { inner: inner.clone() };
                    engine.sync_cameras();
                    engine.sync_videos();
                }
                was_moving = transition.is_some();
                let from = transition.as_ref().map(|(from, t, kind)| (&**from, *t, *kind));
                let canvas = (video.width, video.height);
                let never_seen = inner.preview_seen_ns.load(Ordering::Relaxed) == 0;
                let want = Want {
                    full: session.is_some(),
                    preview: (!skip_preview && (never_seen || inner.preview_visible()))
                        .then(|| inner.preview_size.lock().unwrap_or(canvas)),
                };
                let composed = gpu.as_mut().map(|g| g.compose(&scene, from, Canvas::Main, canvas, &frames, want));
                let composed = match composed {
                    Some(Ok(composed)) => {
                        gpu_errors = 0;
                        if let Some(g) = gpu.as_ref() {
                            *inner.chat_rect.lock() = g.chat_rect;
                            inner.native_sizes.lock().extend(g.native_sizes.iter().map(|(k, v)| (*k, *v)));
                        }
                        composed
                    }
                    other => {
                        if let Some(Err(e)) = other {
                            gpu_errors += 1;
                            if gpu_errors.is_power_of_two() {
                                log::warn!("Fallo del compositor en la GPU ({gpu_errors} seguidos): {e:#}");
                            }
                            if gpu_errors >= 30 {
                                log::error!("El compositor en la GPU no se recupera: se sigue en la CPU");
                                gpu = None;
                                *inner.renderer.lock() = Renderer::Failed;
                            }
                        }
                        let full = Arc::new(compositor::compose_bgra(&scene, Canvas::Main, video.width, video.height, screen));
                        let preview = PixelBuffer::new(video.width as usize, video.height as usize, full.clone());
                        Composed { full: Some(full), preview: Some(preview) }
                    }
                };

                if let (Some((encoder, started)), Some(full)) = (session, composed.full) {
                    let pts = started.elapsed().as_nanos() as u64;
                    encoder.push_bgra(full, pts, 1_000_000_000 / u64::from(fps));
                }
                let fresh = composed.preview.is_some_and(|new| {
                    let old = inner.preview.lock().replace(new.clone());
                    !old.is_some_and(|old| old.same(&new))
                });
                if fresh || last_beat.elapsed() >= PREVIEW_BEAT {
                    last_beat = Instant::now();
                    let _ = inner.preview_tx.try_send(());
                }
                rendered += 1;
                let elapsed = window.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    let fps_now = rendered as f32 / elapsed.as_secs_f32();
                    inner.render_fps_x100.store((fps_now * 100.0) as u32, Ordering::Relaxed);
                    (rendered, window) = (0, Instant::now());
                }
                drop(inner);
                match next.checked_duration_since(Instant::now()) {
                    Some(wait) => std::thread::sleep(wait),
                    None => {
                        if let Some(inner) = weak.upgrade() {
                            inner.frames_lagged.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("No se pudo crear el hilo de composición: {e}");
        }
    }

    pub fn add_destination(&self, dest: &Destination, config: &Config) -> Result<()> {
        if config.dest_canvas(dest) != Canvas::Main {
            bail!(tr("El lienzo vertical todavía no funciona en Linux", "The vertical canvas doesn't work on Linux yet"));
        }
        if let Some(session) = self.inner.session.lock().as_ref()
            && let Some(b) = session.hub.broadcaster.write().as_mut()
        {
            b.add(&dest.for_stream());
        }
        Ok(())
    }

    pub fn remove_destination(&self, id: u64) {
        if let Some(session) = self.inner.session.lock().as_ref()
            && let Some(b) = session.hub.broadcaster.write().as_mut()
        {
            b.remove(id);
        }
    }

    /// Vuelve a alinear el audio con el vídeo en los destinos (botón del
    /// directo). La imagen se retoma en el siguiente keyframe.
    pub fn resync_stream(&self) -> bool {
        if !self.is_streaming() {
            return false;
        }
        let guard = self.inner.session.lock();
        let Some(session) = guard.as_ref() else { return false };
        let now = Instant::now();
        let cutoff = now.saturating_duration_since(session.started).as_millis() as u32;
        let requested = session.hub.broadcaster.read().as_ref().is_some_and(|b| b.resync(cutoff));
        if requested {
            self.inner.mixer.resync(now);
        }
        requested
    }

    pub fn stop_stream(&self) {
        let Some(started) = self.inner.stream_started.lock().take() else { return };
        let hub = self.inner.session.lock().as_ref().map(|s| s.hub.clone());
        if let Some(b) = hub.and_then(|h| h.broadcaster.write().take()) {
            b.stop();
        }
        self.end_idle_session();
        log::info!("Emisión detenida tras {} s", started.elapsed().as_secs());
    }

    /// Graba el lienzo principal en MP4 (H.264 + AAC) en la carpeta de los
    /// ajustes. Si ya se emite, comparte el codificador de la emisión.
    pub fn start_record(&self, config: &Config) -> Result<PathBuf> {
        if !self.inner.running.load(Ordering::Relaxed) {
            bail!(tr("Joelive se está cerrando", "Joelive is closing"));
        }
        if let Some(path) = self.inner.last_record_path.lock().clone().filter(|_| self.is_recording()) {
            return Ok(path);
        }
        let workers = &self.inner.output_workers;
        let (path, error) = self.with_session(config, |hub, info, request_keyframe| {
            let headers = hub.headers.lock().clone();
            let recorder = Recorder::start(&config.output.record_dir, copy_info(info), headers, request_keyframe.clone(), workers)?;
            let out = (recorder.path.clone(), recorder.error.clone());
            *hub.recorder.write() = Some(recorder);
            hub.sync_headers();
            Ok(out)
        })?;
        *self.inner.last_record_error.lock() = error;
        *self.inner.record_started.lock() = Some(Instant::now());
        *self.inner.last_record_path.lock() = Some(path.clone());
        log::info!("Grabando en {}", path.display());
        Ok(path)
    }

    pub fn stop_record(&self) -> Option<PathBuf> {
        let hub = self.inner.session.lock().as_ref().map(|s| s.hub.clone());
        // Al soltar el grabador se cierra su canal: su hilo drena la cola y cierra el MP4.
        let path = hub.and_then(|h| h.recorder.write().take()).map(|r| r.path);
        *self.inner.record_started.lock() = None;
        self.end_idle_session();
        path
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
        let renderer = self.inner.renderer.lock().clone();
        let gpu = self.inner.gpu.lock().sample(&renderer);
        let (cpu_percent, mem_mb) = self.inner.usage.lock().sample();
        let mut stats = Stats {
            gpu,
            cpu_percent,
            mem_mb,
            render_fps: self.inner.render_fps_x100.load(Ordering::Relaxed) as f32 / 100.0,
            frames_lagged: self.inner.frames_lagged.load(Ordering::Relaxed),
            ..Stats::default()
        };
        if let Some(started) = *self.inner.stream_started.lock() {
            stats.streaming = true;
            stats.stream_secs = started.elapsed().as_secs();
        }
        if let Some(started) = *self.inner.record_started.lock() {
            stats.recording = true;
            stats.record_secs = started.elapsed().as_secs();
        }
        stats.record_error = self.inner.last_record_error.lock().lock().clone();
        if let Some(session) = self.inner.session.lock().as_ref() {
            stats.frames_encoded = session.encoder.frames_encoded.load(Ordering::Relaxed);
            let kbps = session.info.video_kbps;
            stats.bitrates = vec![CanvasBitrate { canvas: Canvas::Main, current: kbps, target: kbps }];
            if let Some(r) = session.hub.recorder.read().as_ref() {
                stats.record_bytes = r.bytes.load(Ordering::Relaxed);
            }
            if let Some(b) = session.hub.broadcaster.read().as_ref() {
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
        self.stop_record();
        self.inner.running.store(false, Ordering::Release);
        self.inner.screen.lock().capture = None;
        self.inner.cameras.lock().clear();
        self.inner.videos.lock().clear();
        *self.inner.audio.lock() = AudioSessions::default();
        self.inner.mixer.shutdown();
    }
}

impl Inner {
    /// Escena saliente, progreso (0..1) y tipo de la transición en curso; la
    /// quita al terminar.
    fn transition_progress(&self) -> Option<(Arc<Scene>, f32, TransitionKind)> {
        let mut active = self.active_transition.lock();
        let transition = active.as_ref()?;
        let t = transition.start.elapsed().as_secs_f32() / transition.duration.as_secs_f32().max(0.001);
        if t >= 1.0 {
            *active = None;
            return None;
        }
        Some((transition.from.clone(), t, transition.kind))
    }

    fn preview_visible(&self) -> bool {
        let seen = self.preview_seen_ns.load(Ordering::Relaxed);
        seen != 0 && super::sys::now_ns().saturating_sub(seen) < PREVIEW_IDLE.as_nanos() as u64
    }
}

/// Servidor RTMP falso para las pruebas de la salida y de la UI. Copia del de
/// `engine/core/enhanced_session.rs`, que sólo se compila en macOS.
#[cfg(test)]
mod test_server {
    use crate::engine::flv::Amf;
    use crate::engine::rtmp::{ChunkReader, Message, write_chunks};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Servidor RTMP mínimo: acepta la publicación y reenvía lo que recibe.
    pub(crate) fn fake_server() -> (u16, mpsc::Receiver<Message>) {
        fake_server_with_pause(None)
    }

    fn fake_server_with_pause(resume: Option<mpsc::Receiver<()>>) -> (u16, mpsc::Receiver<Message>) {
        let (port, rx, _) = fake_publications(resume, 0);
        (port, rx)
    }

    /// Acepta `cuts + 1` publicaciones; las `cuts` primeras se cortan al recibir
    /// la señal del emisor devuelto.
    fn fake_publications(
        mut resume: Option<mpsc::Receiver<()>>, cuts: usize,
    ) -> (u16, mpsc::Receiver<Message>, mpsc::Sender<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        let (cut_tx, cut_rx) = mpsc::channel();
        std::thread::spawn(move || {
            for publication in 0..=cuts {
                serve_publication(&listener, &tx, resume.take(), (publication < cuts).then_some(&cut_rx));
            }
        });
        (port, rx, cut_tx)
    }

    fn serve_publication(
        listener: &TcpListener, tx: &mpsc::Sender<Message>, mut resume: Option<mpsc::Receiver<()>>,
        cut: Option<&mpsc::Receiver<()>>,
    ) {
        // Una sonda HTTP local puede abrir el puerto antes que el emisor.
        // Sólo un saludo RTMP inicia la publicación que se comprueba aquí.
        let mut c0c1 = [0u8; 1537];
        let mut sock = loop {
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            if sock.read_exact(&mut c0c1[..1]).is_ok() && c0c1[0] == 3 {
                break sock;
            }
        };
        sock.read_exact(&mut c0c1[1..]).unwrap();
        let mut s = vec![3u8];
        s.extend_from_slice(&[0u8; 1536]);
        s.extend_from_slice(&c0c1[1..]);
        sock.write_all(&s).unwrap();
        let mut c2 = [0u8; 1536];
        sock.read_exact(&mut c2).unwrap();
        let mut reader = ChunkReader::default();
        let mut buf = [0u8; 64 * 1024];
        let reply = |sock: &mut std::net::TcpStream, values: &[Amf]| {
            let mut body = Vec::new();
            values.iter().for_each(|v| v.encode(&mut body));
            let mut out = Vec::new();
            write_chunks(&mut out, 3, 20, 0, 0, &body, 128);
            sock.write_all(&out).unwrap();
        };
        loop {
            let n = match sock.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            for msg in reader.feed(&buf[..n]).unwrap() {
                if msg.type_id == 20 {
                    let cmd = crate::engine::flv::amf_decode_all(&msg.payload);
                    let name = cmd.first().and_then(Amf::as_str).unwrap_or_default().to_string();
                    let txn = cmd.get(1).and_then(Amf::as_f64).unwrap_or(0.0);
                    match name.as_str() {
                        "connect" => reply(&mut sock, &[Amf::str("_result"), Amf::Number(txn), Amf::Null, Amf::Null]),
                        "createStream" => {
                            reply(&mut sock, &[Amf::str("_result"), Amf::Number(txn), Amf::Null, Amf::Number(1.0)])
                        }
                        "publish" => {
                            let key = cmd.get(3).and_then(Amf::as_str).unwrap_or_default().to_string();
                            tx.send(Message { type_id: 0, stream_id: 0, timestamp: 0, payload: key.into_bytes() })
                                .ok();
                            reply(
                                &mut sock,
                                &[
                                    Amf::str("onStatus"),
                                    Amf::Number(0.0),
                                    Amf::Null,
                                    Amf::Object(vec![
                                        ("level".into(), Amf::str("status")),
                                        ("code".into(), Amf::str("NetStream.Publish.Start")),
                                    ]),
                                ],
                            );
                            if let Some(resume) = resume.take() {
                                resume.recv_timeout(Duration::from_secs(10)).unwrap();
                            }
                        }
                        _ => {}
                    }
                } else if matches!(msg.type_id, 8 | 9 | 18) {
                    if tx.send(msg).is_err() || cut.is_some_and(|c| c.try_recv().is_ok()) { return; }
                }
            }
        }
    }
}
#[cfg(test)]
pub(crate) use test_server::fake_server;

/// `StreamInfo` (de `flv.rs`, compartido con macOS) no es `Clone`.
fn copy_info(info: &StreamInfo) -> StreamInfo {
    StreamInfo { ..*info }
}

#[cfg(test)]
#[test]
fn starts_the_videos_of_the_first_scene() {
    let mut config = Config::default();
    config.audio.mic_enabled = false;
    config.audio.system_enabled = false;
    // Basta con que lo intente: el archivo no existe.
    let kind = SourceKind::Video { path: "/no/existe.mp4".into(), looping: true, muted: true };
    let source = crate::config::Source::new("Vídeo", kind, (1920, 1080));
    let id = source.id;
    config.scenes[0].sources.push(source);
    let (engine, _preview) = Engine::new(&config);
    assert!(engine.inner.videos.lock().contains_key(&id));
    assert!(engine.stats().mem_mb > 1.0);
}
