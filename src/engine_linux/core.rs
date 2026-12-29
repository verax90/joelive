//! Núcleo del motor en Linux.
//!
//! Misma API que `src/engine/core.rs` (macOS). Un hilo compone los lienzos (el
//! principal y, si está activado, el vertical) mientras se ve el preview o se
//! emite; en directo codifica cada uno en H.264 por VA-API y lo reparte a sus
//! destinos RTMP con el `Broadcaster` de Midulive. La pantalla llega del portal
//! de Wayland por PipeWire (`capture.rs`); el micro y el audio del sistema, de
//! PipeWire, y se mezclan y codifican en AAC con el mezclador de Midulive.
//! La grabación en MP4 (el escritor de Midulive) lleva su propio codificador,
//! salvo que se elija el de la emisión; cada uno reparte por su `Hub`. Todavía sin Enhanced
//! Broadcasting.

use super::browser::BrowserPage;
use super::video::VideoPlayer;
use super::audio::Mixer;
use super::camera::CameraCapture;
use super::capture::{Frame, ScreenCapture};
use super::devices::AudioCapture;
use super::compositor;
use super::gpu_compositor::{Composed, GpuCompositor, Want};
use super::enhanced::EnhancedState;
use super::flv::{self, StreamInfo};
use super::governor::{ADAPT_INTERVAL, Governor};
use super::gpu::{EncoderStatus, GpuSampler, GpuStats, Renderer};
use super::flv::MediaPacket;
use super::output::{BroadcastOptions, Broadcaster, DestState, Headers, OutputWorkers};
use super::recorder::Recorder;
use super::replay::{Replay, ReplayBuffer};
use super::spectrum::Spectrum;
use super::sys::PixelBuffer;
use super::video_encoder::{KeyframeRequester, VideoEncoder, VideoEncoderConfig};
use crate::config::{AudioSettings, Canvas, Config, Destination, Scene, Source, SourceKind, TransitionKind, TransitionSettings, VideoSettings};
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
    /// Lo que el nivelador sube (+) o baja (−) la voz, en dB.
    pub mic_leveling: f32,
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
    /// Hay una repetición en pantalla (o preparándose).
    pub replaying: bool,
    pub stream_secs: u64,
    pub record_secs: u64,
    /// La grabación está en pausa (`record_secs` no cuenta las pausas).
    pub record_paused: bool,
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
    replay: Mutex<ReplayBuffer>,
    /// Segundos que se guardan para las repeticiones (0: ninguno).
    replay_secs: Arc<AtomicU32>,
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
        self.replay.lock().push(pkt, self.replay_secs.load(Ordering::Relaxed));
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

/// Reparte el audio, que se codifica una vez, a la emisión y a la grabación.
#[derive(Default)]
struct AudioFan {
    hubs: Mutex<Vec<Arc<Hub>>>,
    /// Para quien se suma con el audio ya en marcha.
    header: Mutex<Option<MediaPacket>>,
}

impl AudioFan {
    fn push(&self, pkt: &MediaPacket) {
        let hubs = self.hubs.lock();
        if pkt.header {
            *self.header.lock() = Some(pkt.clone());
        }
        for hub in hubs.iter() {
            hub.push(pkt);
        }
    }

    fn add(&self, hub: &Arc<Hub>) {
        let mut hubs = self.hubs.lock();
        if let Some(header) = self.header.lock().as_ref() {
            hub.push(header);
        }
        hubs.push(hub.clone());
    }

    fn remove(&self, hub: &Arc<Hub>) {
        self.hubs.lock().retain(|h| !Arc::ptr_eq(h, hub));
    }
}

/// Un codificador de vídeo en marcha y a quién reparte.
struct Track {
    encoder: Arc<VideoEncoder>,
    hub: Arc<Hub>,
    info: StreamInfo,
    request_keyframe: KeyframeRequester,
    governor: Option<Mutex<Governor>>,
}

impl Track {
    /// Un lienzo de `size` a `kbps`. Con `record`, el de la grabación con
    /// calidad propia.
    fn open(size: (u32, u32), fps: u32, kbps: u32, config: &Config, record: bool, replay_secs: &Arc<AtomicU32>) -> Result<Self> {
        let output = &config.output;
        let info = StreamInfo {
            width: size.0,
            height: size.1,
            fps,
            video_kbps: kbps,
            audio_kbps: output.audio_bitrate_kbps,
            hevc: false,
        };
        let hub = Arc::new(Hub { replay_secs: replay_secs.clone(), ..Hub::default() });
        hub.headers.lock().update(&flv::metadata_packet(&info));
        let to_hub = hub.clone();
        let encoder = VideoEncoder::start(
            &VideoEncoderConfig {
                width: size.0,
                height: size.1,
                fps,
                bitrate_kbps: info.video_kbps,
                keyframe_interval_sec: output.keyframe_interval_sec,
                variable: record,
            },
            Box::new(move |pkt| to_hub.push(&pkt)),
        )?;
        let weak = Arc::downgrade(&encoder);
        let request_keyframe: KeyframeRequester = Arc::new(move |_, need| {
            if let Some(encoder) = weak.upgrade() {
                encoder.request(need);
            }
        });
        let governor =
            (!record && output.dynamic_bitrate).then(|| Mutex::new(Governor::new(info.video_kbps, 1)));
        Ok(Self { encoder, hub, info, request_keyframe, governor })
    }

    /// Bitrate dinámico: baja si la red no da abasto y sube al recuperarse.
    fn adapt(&self, now: Instant) {
        let Some(governor) = &self.governor else { return };
        let current = self.encoder.bitrate_kbps();
        let next = match self.hub.broadcaster.read().as_ref() {
            Some(broadcaster) => governor.lock().step(&broadcaster.queue_samples(), current, now),
            // Se dejó de emitir y se sigue grabando este vídeo: sin red de por medio.
            None => (current < self.info.video_kbps).then_some(self.info.video_kbps),
        };
        if let Some(kbps) = next {
            self.encoder.set_bitrate(kbps);
            log::info!("Bitrate dinámico: {current} → {kbps} kbps");
        }
    }
}

/// Lo que está en marcha mientras se emite o se graba.
struct Session {
    started: Instant,
    audio: Arc<AudioFan>,
    /// El vídeo de la emisión (y de la grabación, si es «igual que la emisión»).
    stream: Option<Track>,
    /// El del lienzo vertical, para sus destinos.
    vertical: Option<Track>,
    /// El de la grabación con calidad propia.
    record: Option<Track>,
    /// El de la grabación del lienzo vertical con calidad propia.
    record_vertical: Option<Track>,
}

/// Donde el hilo de un grabador deja su fallo.
type RecordError = Arc<Mutex<Option<String>>>;

/// Cada codificador de vídeo de una sesión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Stream,
    Vertical,
    Record,
    RecordVertical,
}

impl Slot {
    /// El de la emisión de un lienzo.
    fn of(canvas: Canvas) -> Self {
        match canvas {
            Canvas::Main => Slot::Stream,
            Canvas::Vertical => Slot::Vertical,
        }
    }
}

impl Session {
    fn track(&mut self, slot: Slot) -> &mut Option<Track> {
        match slot {
            Slot::Stream => &mut self.stream,
            Slot::Vertical => &mut self.vertical,
            Slot::Record => &mut self.record,
            Slot::RecordVertical => &mut self.record_vertical,
        }
    }

    /// Todos los codificadores en marcha.
    fn tracks(&self) -> impl Iterator<Item = &Track> {
        [&self.stream, &self.vertical, &self.record, &self.record_vertical].into_iter().flatten()
    }

    /// Los que emiten: el del lienzo principal y el del vertical.
    fn streams(&self) -> impl Iterator<Item = (Canvas, &Track)> {
        [(Canvas::Main, &self.stream), (Canvas::Vertical, &self.vertical)].into_iter().filter_map(|(c, t)| Some((c, t.as_ref()?)))
    }
}

fn ix(canvas: Canvas) -> usize {
    match canvas {
        Canvas::Main => 0,
        Canvas::Vertical => 1,
    }
}

/// ¿Se ve la fuente en algún lienzo activo?
fn shown(source: &Source, vertical: bool) -> bool {
    source.visible || (vertical && source.layout(Canvas::Vertical).visible)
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
    pub cutouts: HashMap<String, super::segment::Cutout>,
    /// El mensaje del chat que se pinta en las fuentes «Chat individual».
    pub chat: Option<ShownChat>,
    /// La alerta que se pinta en las fuentes «Alertas de Twitch».
    pub alert: Option<Shown<crate::config::TwitchAlert>>,
    /// Los últimos mensajes del chat, para las fuentes «Chat».
    pub messages: Arc<Vec<crate::config::ChatMessage>>,
    /// Se está emitiendo o grabando: los mensajes de ejemplo no salen.
    pub live: bool,
    /// La canción del reproductor, si alguna fuente «Ahora suena» lo pide.
    pub now_playing: Option<crate::config::Track>,
    /// El tiempo de cada lugar que pide alguna fuente «El tiempo».
    pub weather: HashMap<String, crate::config::Track>,
    /// El último seguidor y el último suscriptor de Twitch.
    pub last_events: crate::config::LastEvents,
    /// Lo que suena, si alguna fuente «Visualizador» lo pide.
    pub spectrum: Option<super::spectrum::Levels>,
    /// La repetición en marcha y su opacidad, para las fuentes «Repetición».
    pub replay: Option<(Frame, f32)>,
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
    last_events: Mutex<crate::config::LastEvents>,
    /// Lo que acompaña a la alerta a la vista (su clave y su imagen o vídeo, si lleva).
    alert_media: Mutex<Option<(u64, Option<super::alert_media::AlertMedia>)>>,
    /// Dónde ha quedado el mensaje actual en cada lienzo (para la X de la interfaz).
    chat_rect: Mutex<[Option<(f32, f32, f32, f32)>; 2]>,
    /// Tamaño nativo de cada fuente con imagen (ver `native_size`).
    native_sizes: Mutex<HashMap<u64, (f32, f32)>>,
    gpu: Mutex<GpuSampler>,
    usage: Mutex<super::usage::UsageSampler>,
    scene: Mutex<Arc<Scene>>,
    transition: Mutex<TransitionSettings>,
    active_transition: Mutex<Option<Transition>>,
    video: Mutex<VideoSettings>,
    /// Tamaño del lienzo vertical (`None`: desactivado).
    vertical: Mutex<Option<(u32, u32)>>,
    /// Por lienzo: [principal, vertical].
    preview: Mutex<[Option<PixelBuffer>; 2]>,
    preview_tx: async_channel::Sender<()>,
    /// A qué tamaño (píxeles de pantalla) pinta la ventana cada lienzo; sin él, entero.
    preview_size: Mutex<[Option<(u32, u32)>; 2]>,
    /// Lienzos que se ven en el preview.
    preview_canvases: Mutex<[bool; 2]>,
    session: Mutex<Option<Session>>,
    stream_started: Mutex<Option<Instant>>,
    record_started: Mutex<Option<Instant>>,
    /// Lo que suman las pausas ya terminadas y cuándo empezó la que está en curso.
    record_pauses: Mutex<(Duration, Option<Instant>)>,
    last_record_path: Mutex<Option<PathBuf>>,
    /// El fallo de cada archivo de la grabación (el principal y el vertical).
    last_record_errors: Mutex<Vec<RecordError>>,
    output_workers: OutputWorkers,
    render_fps_x100: AtomicU32,
    frames_lagged: AtomicU64,
    screen: Mutex<Screen>,
    cameras: Mutex<HashMap<String, CameraSlot>>,
    /// Vídeos de la escena, por id de fuente. `None`: no se pudo abrir (con su ruta).
    videos: Mutex<HashMap<u64, (String, Option<VideoPlayer>)>>,
    /// Páginas web de la escena, por id de fuente.
    browsers: Mutex<HashMap<u64, BrowserPage>>,
    /// Recorte de la persona de las cámaras con «Quitar el fondo», por id.
    cutouts: Mutex<HashMap<String, super::segment::Cutter>>,
    replay: Mutex<Option<Replay>>,
    /// Se está preparando una repetición.
    replay_opening: AtomicBool,
    /// Lo que pide la fuente «Repetición» más larga de todas las escenas.
    replay_secs: Arc<AtomicU32>,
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
            last_events: Mutex::default(),
            alert_media: Mutex::default(),
            replay: Mutex::default(),
            replay_opening: AtomicBool::new(false),
            replay_secs: Arc::new(AtomicU32::new(longest_replay(&config.scenes))),
            sounds: Default::default(),
            chat_rect: Mutex::default(),
            native_sizes: Mutex::default(),
            gpu: Mutex::default(),
            usage: Mutex::default(),
            scene: Mutex::new(Arc::new(config.active_scene().clone())),
            transition: Mutex::new(config.transition),
            active_transition: Mutex::default(),
            video: Mutex::new(config.video.clone()),
            vertical: Mutex::new(config.vertical.enabled.then_some((config.vertical.width, config.vertical.height))),
            preview: Mutex::default(),
            preview_tx: tx,
            preview_size: Mutex::default(),
            preview_canvases: Mutex::new([true, false]),
            session: Mutex::default(),
            stream_started: Mutex::default(),
            record_started: Mutex::default(),
            record_pauses: Mutex::default(),
            last_record_path: Mutex::default(),
            last_record_errors: Mutex::default(),
            output_workers: OutputWorkers::default(),
            render_fps_x100: AtomicU32::new(0),
            frames_lagged: AtomicU64::new(0),
            screen: Mutex::default(),
            cameras: Mutex::default(),
            videos: Mutex::default(),
            browsers: Mutex::default(),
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
        let vertical = self.inner.has_vertical();
        self.inner.scene.lock().sources.iter().any(|s| shown(s, vertical) && matches!(s.kind, SourceKind::ChatFeed(_)))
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
            *self.inner.chat_rect.lock() = [None; 2];
        }
    }

    /// Reproduce un sonido de la botonera: por los altavoces y en el directo.
    pub fn play_sound(&self, path: &str, volume: f32) -> Result<()> {
        // Con el audio del sistema capturado, ya entra por ahí.
        let to_mix = self.inner.audio.lock().system.is_none();
        self.inner.sounds.play(path, volume, &self.inner.mixer, to_mix)
    }

    /// Dice una frase del lector de chat (un WAV recién hecho): por los
    /// altavoces y en el directo.
    pub fn play_speech(&self, path: &str, volume: f32) -> Result<()> {
        // Con el audio del sistema capturado, ya entra por ahí.
        let to_mix = self.inner.audio.lock().system.is_none();
        self.inner.sounds.play_fresh(path, volume, &self.inner.mixer, to_mix)
    }

    /// El sonido de una alerta de Twitch (`path` vacío: el de Joelive).
    /// `on_stream: false` es una prueba: sólo por los altavoces.
    pub fn play_alert_sound(&self, path: &str, volume: f32, on_stream: bool) -> Result<()> {
        let path = if path.trim().is_empty() { super::sounds::default_alert()? } else { path.trim().to_string() };
        // Con el audio del sistema capturado, ya entra por ahí.
        let to_mix = on_stream && self.inner.audio.lock().system.is_none();
        self.inner.sounds.play(&path, volume, &self.inner.mixer, to_mix)
    }

    /// Suena un aviso del chat, sólo para quien emite.
    pub fn play_alert(&self) {
        self.inner.sounds.play_alert(&self.inner.mixer);
    }

    /// Para todos los sonidos de la botonera.
    pub fn stop_sounds(&self) {
        self.inner.sounds.stop_all();
    }

    /// El último seguidor y el último suscriptor, para sus rótulos.
    pub fn set_last_events(&self, last: &crate::config::LastEvents) {
        *self.inner.last_events.lock() = last.clone();
    }

    /// Muestra (o quita) una alerta en las fuentes «Alertas de Twitch».
    pub fn set_twitch_alert(&self, alert: Option<crate::config::TwitchAlert>) {
        // La misma alerta (llega su foto) sigue con lo que ya tenía.
        let fresh = alert.as_ref().filter(|alert| self.inner.alert_media.lock().as_ref().map(|(key, _)| *key) != Some(alert.key));
        let opened = fresh.map(|alert| {
            let scene = self.inner.scene.lock().clone();
            let path = scene.sources.iter().find_map(|s| match &s.kind {
                SourceKind::TwitchAlerts(style) if (alert.test || style.shows(alert.event)) && !style.media_path.trim().is_empty() => {
                    Some(style.media_path.clone())
                }
                _ => None,
            });
            // Antes de abrir el nuevo se cierra el anterior (su sonido se corta).
            // Se abre sin el cerrojo: un GIF tarda y el lienzo no espera.
            *self.inner.alert_media.lock() = None;
            let media = path.and_then(|path| {
                // Una prueba no suena en el directo.
                super::alert_media::AlertMedia::open(&path, alert.test, &self.inner.mixer)
                    .map_err(|e| log::warn!("Imagen o vídeo de la alerta: {e:#}"))
                    .ok()
            });
            (alert.key, media)
        });
        // Los dos a la vez: el lienzo no ve la imagen sin su alerta (y la tiraría).
        let mut media = self.inner.alert_media.lock();
        if opened.is_some() {
            *media = opened;
        }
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
        let vertical = self.inner.has_vertical();
        let mut wanted: HashMap<u64, (String, bool, bool)> = HashMap::new();
        for source in from.iter().chain([&scene]).flat_map(|scene| &scene.sources).filter(|s| shown(s, vertical)) {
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
        drop(videos);
        // Las páginas web, igual: abiertas sólo mientras se ven.
        let wanted: HashMap<u64, &crate::config::BrowserSource> = from
            .iter()
            .chain([&scene])
            .flat_map(|scene| &scene.sources)
            .filter(|s| shown(s, vertical))
            .filter_map(|s| match &s.kind {
                SourceKind::Browser(b) => Some((s.id, b)),
                _ => None,
            })
            .collect();
        let mut browsers = self.inner.browsers.lock();
        browsers.retain(|id, page| wanted.get(id).is_some_and(|b| b.same_page(&page.source)));
        for (id, source) in wanted {
            if let Some(page) = browsers.get_mut(&id) {
                if page.source != *source {
                    page.set_sound(source);
                }
            } else if !browsers.contains_key(&id)
                && let Some(page) = BrowserPage::start(source, Some(&self.inner.mixer))
            {
                browsers.insert(id, page);
            }
        }
    }

    /// Abre las cámaras que se ven (en la escena o en la que sale de una
    /// transición) y cierra las demás. Abrir una cámara tarda: otro hilo.
    fn sync_cameras(&self) {
        let scene = self.inner.scene.lock().clone();
        let from = self.inner.active_transition.lock().as_ref().map(|t| t.from.clone());
        let vertical = self.inner.has_vertical();
        let wanted: std::collections::HashSet<String> = std::iter::once(&scene)
            .chain(from.as_ref())
            .flat_map(|scene| scene.sources.iter())
            .filter(|s| shown(s, vertical))
            .filter_map(|s| match &s.kind {
                SourceKind::Camera { device_id } => Some(device_id.clone()),
                _ => None,
            })
            .collect();
        // Las que separan a la persona del fondo, y cuánto se desenfoca este.
        let mut cut: HashMap<String, Option<f32>> = HashMap::new();
        for source in std::iter::once(&scene).chain(from.as_ref()).flat_map(|scene| &scene.sources) {
            let SourceKind::Camera { device_id } = &source.kind else { continue };
            let fx = &source.effects;
            if shown(source, vertical) && fx.needs_cutout() {
                let blur = cut.entry(device_id.clone()).or_default();
                if fx.blur_background {
                    *blur = Some(blur.unwrap_or(0.0).max(fx.blur));
                }
            }
        }
        {
            let mut cutouts = self.inner.cutouts.lock();
            cutouts.retain(|id, _| cut.contains_key(id));
            for (id, blur) in cut {
                if let Some(cutter) = cutouts.get(&id) {
                    cutter.set_blur(blur);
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
                        cutter.set_blur(blur);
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
        let vertical = self.inner.has_vertical();
        let wanted = scene.sources.iter().find(|s| {
            shown(s, vertical) && matches!(s.kind, SourceKind::Display { .. } | SourceKind::Window { .. })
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

    pub fn set_scenes(&self, scenes: &[Scene]) {
        self.inner.replay_secs.store(longest_replay(scenes), Ordering::Relaxed);
    }

    /// Muestra los últimos segundos en la fuente «Repetición» de la escena. El
    /// resultado llega por el canal: la ruta del clip, si se guarda.
    pub fn play_replay(&self, config: &Config) -> Result<async_channel::Receiver<Result<Option<PathBuf>>>> {
        let scene = self.inner.scene.lock().clone();
        let vertical = self.inner.has_vertical();
        let Some(source) = scene.sources.iter().filter(|s| shown(s, vertical)).find_map(|s| match &s.kind {
            SourceKind::Replay(r) => Some(r.clone()),
            _ => None,
        }) else {
            bail!(tr("Esta escena no tiene una fuente «Repetición» visible", "This scene has no visible “Replay” source"));
        };
        let guard = self.inner.session.lock();
        let Some(session) = guard.as_ref() else {
            bail!(tr("Las repeticiones funcionan mientras emites o grabas", "Replays work while you're streaming or recording"));
        };
        // La grabación tiene más calidad; vale la emisión si aquélla acaba de empezar.
        let clips = [&session.record, &session.stream].into_iter().flatten();
        let best = clips.filter_map(|t| Some((t.hub.replay.lock().clip(source.secs)?, copy_info(&t.info)))).reduce(|a, b| {
            if b.0.length_ms > a.0.length_ms + 500 { b } else { a }
        });
        drop(guard);
        let Some((clip, info)) = best else {
            bail!(tr("Aún no hay nada que repetir: espera un par de segundos", "Nothing to replay yet: wait a couple of seconds"));
        };
        if self.inner.replay_opening.swap(true, Ordering::AcqRel) {
            bail!(tr("Ya se está preparando una repetición", "A replay is already on its way"));
        }
        let dir = source.save.then(|| config.output.record_dir.clone());
        let (tx, rx) = async_channel::bounded(1);
        let inner = self.inner.clone();
        let spawned = std::thread::Builder::new().name("joelive-replay".into()).spawn(move || {
            let opened = Replay::open(&clip, &info, dir.as_deref(), f64::from(source.speed) / 100.0);
            let result = opened.map(|(replay, saved)| {
                log::info!("Repetición de {:.1} s al {} %", clip.length_ms as f32 / 1000.0, source.speed);
                // La anterior se cierra fuera del candado.
                let old = inner.replay.lock().replace(replay);
                drop(old);
                saved
            });
            inner.replay_opening.store(false, Ordering::Release);
            let _ = tx.try_send(result);
        });
        if let Err(e) = spawned {
            self.inner.replay_opening.store(false, Ordering::Release);
            return Err(e.into());
        }
        Ok(rx)
    }

    pub fn stop_replay(&self) {
        let old = self.inner.replay.lock().take();
        drop(old);
    }

    pub fn set_source_geometry(&self, id: u64, canvas: Canvas, rect: crate::config::Rect, crop: crate::config::Crop) {
        let mut guard = self.inner.scene.lock();
        let mut scene = (**guard).clone();
        if let Some(source) = scene.sources.iter_mut().find(|s| s.id == id) {
            source.set_geometry(canvas, rect, crop);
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

    /// Activa (con su tamaño) o desactiva el lienzo vertical. Mientras se emite
    /// o se graba en vertical, no cambia.
    pub fn set_vertical(&self, size: Option<(u32, u32)>) {
        if self.inner.session.lock().as_ref().is_some_and(|s| s.vertical.is_some() || s.record_vertical.is_some()) {
            return;
        }
        if std::mem::replace(&mut *self.inner.vertical.lock(), size) == size {
            return;
        }
        // Lo que sólo se veía en el vertical se abre o se cierra con él.
        self.sync_screen();
        self.sync_cameras();
        self.sync_videos();
    }

    /// Lienzos que se ven en el preview (al menos uno; sin ninguno, el principal).
    pub fn set_preview_canvases(&self, canvases: &[Canvas]) {
        let mut wanted = [false; 2];
        for canvas in canvases {
            wanted[ix(*canvas)] = true;
        }
        if wanted == [false; 2] {
            wanted[ix(Canvas::Main)] = true;
        }
        *self.inner.preview_canvases.lock() = wanted;
    }

    /// «Recargar» de una fuente de navegador: vuelve a cargar su página.
    pub fn restart_capture(&self, kind: &SourceKind) {
        let SourceKind::Browser(source) = kind else { return };
        for page in self.inner.browsers.lock().values().filter(|p| p.source.same_page(source)) {
            page.reload();
        }
    }

    pub fn apply_audio(&self, audio: &AudioSettings) {
        let mixer = &self.inner.mixer;
        mixer.mic.set_volume(audio.mic_volume);
        mixer.mic.set_muted(audio.mic_muted);
        mixer.mic.set_voice_processing(audio.voice_processing);
        mixer.mic.set_voice_leveling(audio.voice_leveling);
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
        let browsers = self.inner.browsers.lock();
        let health = |id: u64, kind: &SourceKind| match kind {
            SourceKind::Browser(_) => match browsers.get(&id) {
                Some(page) if page.frames() > 0 => FrameHealth::Ok,
                _ => FrameHealth::Missing,
            },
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
        self.inner.preview.lock()[ix(canvas)].clone()
    }

    pub fn set_preview_size(&self, canvas: Canvas, width: u32, height: u32) {
        self.inner.preview_size.lock()[ix(canvas)] = Some((width.max(64), height.max(64)));
    }

    pub fn preview_seen(&self) {
        self.inner.preview_seen_ns.store(super::sys::now_ns().max(1), Ordering::Relaxed);
    }

    pub fn preview_visible(&self) -> bool {
        self.inner.preview_visible()
    }

    pub fn chat_rect(&self, canvas: Canvas) -> Option<(f32, f32, f32, f32)> {
        self.inner.chat_rect.lock()[ix(canvas)]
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

    /// Arranca el codificador de `slot` (el de la emisión de un lienzo o, con
    /// `Slot::Record`, uno propio para grabar) a `kbps` y el audio si no lo están, e instala la
    /// salida con `install`. Un codificador nuevo se publica después de
    /// instalarla: el hilo de render no le manda nada hasta entonces, así que
    /// la salida recibe el primer keyframe (el driver iHD no deja forzar otro
    /// durante el primer GOP).
    fn with_track<R>(
        &self, config: &Config, slot: Slot, kbps: u32,
        install: impl FnOnce(&Arc<Hub>, &StreamInfo, &KeyframeRequester) -> Result<R>,
    ) -> Result<R> {
        let mut guard = self.inner.session.lock();
        if let Some(track) = guard.as_mut().and_then(|s| s.track(slot).as_ref()) {
            let result = install(&track.hub, &track.info, &track.request_keyframe);
            if result.is_ok() {
                (track.request_keyframe)(None, super::video_encoder::KeyframeNeed::Now);
            }
            return result;
        }
        // Con algo ya en marcha, el lienzo no cambia de tamaño.
        let video = if guard.is_some() { self.inner.video.lock().clone() } else { config.video.clone() };
        let upright = matches!(slot, Slot::Vertical | Slot::RecordVertical);
        // Con el otro codificador del vertical ya en marcha, su tamaño es el que hay.
        let live_vertical = guard.as_ref().and_then(|s| s.vertical.as_ref().or(s.record_vertical.as_ref())).map(|t| (t.info.width, t.info.height));
        let size = match upright {
            true => live_vertical.unwrap_or((config.vertical.width, config.vertical.height)),
            false => (video.width, video.height),
        };
        let own_quality = matches!(slot, Slot::Record | Slot::RecordVertical);
        let track = Track::open(size, video.fps, kbps, config, own_quality, &self.inner.replay_secs)?;
        if upright {
            *self.inner.vertical.lock() = Some(size);
        }
        let fresh = guard.is_none();
        if fresh {
            *self.inner.video.lock() = video;
            let audio = Arc::new(AudioFan::default());
            let fan = audio.clone();
            // El audio marca el inicio: sus tiempos y los del vídeo cuentan desde aquí.
            let started =
                self.inner.mixer.start_encoding(config.output.audio_bitrate_kbps, Box::new(move |pkt| fan.push(&pkt)))?;
            *guard = Some(Session { started, audio, stream: None, vertical: None, record: None, record_vertical: None });
        }
        let Some(session) = guard.as_mut() else { bail!("sin sesión") };
        session.audio.add(&track.hub);
        match install(&track.hub, &track.info, &track.request_keyframe) {
            Ok(result) => {
                *session.track(slot) = Some(track);
                Ok(result)
            }
            Err(e) => {
                session.audio.remove(&track.hub);
                if fresh {
                    *guard = None;
                    self.inner.mixer.stop_encoding();
                }
                Err(e)
            }
        }
    }

    /// Para los codificadores que ya no usa nadie, y el audio si no queda ninguno.
    fn end_idle_session(&self) {
        let mut guard = self.inner.session.lock();
        let Some(session) = guard.as_mut() else { return };
        let audio = session.audio.clone();
        let mut ended = Vec::new();
        for slot in [&mut session.stream, &mut session.vertical, &mut session.record, &mut session.record_vertical] {
            if let Some(track) = slot.take_if(|t| t.hub.idle()) {
                audio.remove(&track.hub);
                ended.push(track);
            }
        }
        if session.tracks().next().is_none() {
            *guard = None;
            self.inner.mixer.stop_encoding();
        }
        drop(guard);
        for track in ended {
            track.encoder.stop();
        }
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
        for dest in &destinations {
            super::rtmp::parse_url(&dest.server).map_err(|e| anyhow::anyhow!("{}: {e}", dest.name))?;
        }
        for canvas in Canvas::ALL {
            let dests: Vec<Destination> = destinations.iter().filter(|d| config.dest_canvas(d) == canvas).cloned().collect();
            if dests.is_empty() {
                continue;
            }
            if let Err(e) = self.start_broadcast(config, canvas, &dests) {
                // Un lienzo sin el otro no es lo que se pidió: se para lo ya arrancado.
                self.stop_broadcasts();
                return Err(e);
            }
        }
        *self.inner.stream_started.lock() = Some(Instant::now());
        Ok(())
    }

    /// Arranca la emisión de un lienzo a sus destinos.
    fn start_broadcast(&self, config: &Config, canvas: Canvas, dests: &[Destination]) -> Result<()> {
        let workers = self.inner.output_workers.clone();
        let kbps = match canvas {
            Canvas::Main => config.output.video_bitrate_kbps,
            Canvas::Vertical => config.stream_bitrate(canvas),
        };
        let (info_video, info_fps, size, audio_kbps) = self.with_track(config, Slot::of(canvas), kbps, |hub, info, request_keyframe| {
            let options = BroadcastOptions {
                hevc: false,
                auto_reconnect: config.output.auto_reconnect,
                max_reconnect_attempts: None,
                video_tracks: 1,
            };
            let headers = hub.headers.lock().clone();
            *hub.broadcaster.write() = Some(Broadcaster::start(workers, dests, options, headers, request_keyframe.clone()));
            hub.sync_headers();
            Ok((info.video_kbps, info.fps, (info.width, info.height), info.audio_kbps))
        })?;
        for dest in dests {
            self.add_audio_rate(dest);
        }
        let names: Vec<&str> = dests.iter().map(|d| d.name.as_str()).collect();
        log::info!(
            "Emisión iniciada: {} · {}×{}@{} · {} kbps · audio {} kbps",
            names.join(", "), size.0, size.1, info_fps, info_video, audio_kbps,
        );
        Ok(())
    }

    /// Corta la emisión de todos los lienzos y para lo que ya no usa nadie.
    fn stop_broadcasts(&self) {
        let hubs: Vec<_> =
            self.inner.session.lock().iter().flat_map(|s| s.streams()).map(|(_, t)| t.hub.clone()).collect();
        for hub in hubs {
            let broadcaster = hub.broadcaster.write().take();
            if let Some(b) = broadcaster {
                b.stop();
            }
        }
        self.end_idle_session();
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
            let mut had_vertical = false;
            let mut rendered = 0u32;
            let mut frame_count = 0u64;
            let mut last_beat = Instant::now();
            let mut last_adapt = Instant::now();
            let mut last_tick = None;
            let mut spectrum: Option<(Spectrum, Instant)> = None;
            let mut player: Option<super::now_playing::Watch> = None;
            let mut weather: HashMap<String, super::weather::Watch> = HashMap::new();
            let mut samples = Vec::new();
            let mut window = Instant::now();
            loop {
                let Some(inner) = weak.upgrade() else { return };
                if !inner.running.load(Ordering::Acquire) {
                    return;
                }
                let session = inner.session.lock().as_ref().map(|s| {
                    if last_adapt.elapsed() >= ADAPT_INTERVAL {
                        last_adapt = Instant::now();
                        for (_, track) in s.streams() {
                            track.adapt(last_adapt);
                        }
                    }
                    // Por lienzo: cada uno va también a su grabación.
                    let encoder = |t: &Option<Track>| t.as_ref().map(|t| t.encoder.clone());
                    let encoders = [
                        vec![encoder(&s.stream), encoder(&s.record)],
                        vec![encoder(&s.vertical), encoder(&s.record_vertical)],
                    ];
                    (encoders.map(|e| e.into_iter().flatten().collect::<Vec<_>>()), s.started)
                });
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
                let (_, tick, next) = super::sys::video_ticks(Instant::now(), fps);
                let scene = inner.scene.lock().clone();
                let vertical = *inner.vertical.lock();
                // Sólo se analiza el sonido si hay un visualizador a la vista.
                let listens =
                    |s: &Scene| s.sources.iter().any(|s| shown(s, vertical.is_some()) && matches!(s.kind, SourceKind::Visualizer(_)));
                let levels = listens(&scene).then(|| {
                    let (spectrum, last) = spectrum.get_or_insert_with(|| (Spectrum::new(), Instant::now()));
                    let secs = std::mem::replace(last, Instant::now()).elapsed().as_secs_f32();
                    inner.mixer.recent(&mut samples);
                    spectrum.update(&samples, super::audio::SAMPLE_RATE, secs)
                });
                // Sólo se pregunta al reproductor con un «Ahora suena» a la vista.
                let wants_song = scene.sources.iter().any(|s| shown(s, vertical.is_some()) && matches!(s.kind, SourceKind::NowPlaying(_)));
                if !wants_song {
                    player = None;
                }
                let song = wants_song.then(|| player.get_or_insert_with(super::now_playing::Watch::start).latest()).flatten();
                // Lo mismo con el tiempo: un vigía por lugar a la vista.
                let places: Vec<&str> = scene
                    .sources
                    .iter()
                    .filter(|s| shown(s, vertical.is_some()))
                    .filter_map(|s| match &s.kind {
                        SourceKind::Weather(look) => Some(look.title.trim()).filter(|place| !place.is_empty()),
                        _ => None,
                    })
                    .collect();
                weather.retain(|place, _| places.contains(&place.as_str()));
                for place in places {
                    if !weather.contains_key(place) {
                        weather.insert(place.to_string(), super::weather::Watch::start(place));
                    }
                }
                let replay = {
                    let mut current = inner.replay.lock();
                    if current.as_ref().is_some_and(Replay::ended) {
                        // Cerrarla puede tardar: en otro hilo.
                        let old = current.take();
                        let _ = std::thread::Builder::new().name("joelive-replay".into()).spawn(move || drop(old));
                    }
                    current.as_mut().and_then(Replay::frame)
                };
                let mut frames = Frames {
                    replay,
                    spectrum: levels,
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
                    // Las páginas web van con los vídeos: una imagen por fuente.
                    videos: inner
                        .videos
                        .lock()
                        .iter()
                        .filter_map(|(id, (_, v))| Some((*id, v.as_ref()?.latest()?)))
                        .chain(inner.browsers.lock().iter().filter_map(|(id, page)| Some((*id, page.latest()?))))
                        .collect(),
                    cutouts: inner.cutouts.lock().iter().filter_map(|(id, c)| Some((id.clone(), c.latest()?))).collect(),
                    chat: inner.chat.lock().shown(Instant::now()),
                    // Las de prueba del editor no salen en un directo ni en una
                    // grabación (en Linux el preview es el mismo lienzo).
                    alert: inner.alert.lock().shown(Instant::now()).filter(|a| !a.message.test || session.is_none()),
                    messages: inner.chat_messages.lock().clone(),
                    live: session.is_some(),
                    now_playing: song,
                    weather: weather.iter().filter_map(|(place, watch)| Some((place.clone(), watch.latest()?))).collect(),
                    last_events: inner.last_events.lock().clone(),
                };
                // La imagen o el vídeo de la alerta dura lo que ella a la vista.
                {
                    let mut media = inner.alert_media.lock();
                    let pending = inner.alert.lock().current.is_some();
                    match (&frames.alert, media.as_ref()) {
                        (None, Some(_)) if !pending => *media = None,
                        (Some(shown), Some((key, Some(media)))) if shown.message.key == *key => {
                            if let Some(frame) = media.latest(Instant::now()) {
                                frames.videos.insert(super::alert_media::ALERT_MEDIA, frame);
                            }
                        }
                        _ => {}
                    }
                }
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
                let never_seen = inner.preview_seen_ns.load(Ordering::Relaxed) == 0;
                let previewing = !skip_preview && (never_seen || inner.preview_visible());
                // El vertical sólo se ve si existe; si no queda ninguno, el principal.
                let mut in_preview = *inner.preview_canvases.lock();
                in_preview[ix(Canvas::Vertical)] &= vertical.is_some();
                in_preview[ix(Canvas::Main)] |= !in_preview[ix(Canvas::Vertical)];
                if vertical.is_none() && std::mem::take(&mut had_vertical) {
                    if let Some(g) = gpu.as_mut() {
                        g.release(Canvas::Vertical);
                    }
                    inner.preview.lock()[ix(Canvas::Vertical)] = None;
                    inner.chat_rect.lock()[ix(Canvas::Vertical)] = None;
                }
                let (mut encoders, started) = session.map_or((Default::default(), None), |(e, started)| (e, Some(started)));
                // La hora en que tocaba, no la de acabar de componerlo: van a ritmo fijo.
                let pts = started
                    .filter(|_| last_tick.replace(tick) != Some(tick))
                    .map(|started| tick.saturating_duration_since(started).as_nanos() as u64);
                let mut fresh = false;
                for canvas in Canvas::ALL {
                    let size = match canvas {
                        Canvas::Main => (video.width, video.height),
                        Canvas::Vertical => match vertical {
                            Some(size) => size,
                            None => continue,
                        },
                    };
                    had_vertical |= canvas == Canvas::Vertical;
                    let encoders: Vec<Arc<VideoEncoder>> = std::mem::take(&mut encoders[ix(canvas)]);
                    let want = Want {
                        full: !encoders.is_empty(),
                        preview: (previewing && in_preview[ix(canvas)])
                            .then(|| inner.preview_size.lock()[ix(canvas)].unwrap_or(size)),
                    };
                    if !want.full && want.preview.is_none() {
                        continue;
                    }
                    let composed = gpu.as_mut().map(|g| g.compose(&scene, from, canvas, size, &frames, want));
                    let composed = match composed {
                        Some(Ok(composed)) => {
                            gpu_errors = 0;
                            if let Some(g) = gpu.as_ref() {
                                inner.chat_rect.lock()[ix(canvas)] = g.chat_rect;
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
                            let full = Arc::new(compositor::compose_bgra(&scene, canvas, size.0, size.1, screen));
                            let preview = PixelBuffer::new(size.0 as usize, size.1 as usize, full.clone());
                            Composed { full: Some(full), preview: Some(preview) }
                        }
                    };
                    if let (Some(pts), Some(full)) = (pts, composed.full) {
                        for encoder in encoders {
                            encoder.push_bgra(full.clone(), pts, 1_000_000_000 / u64::from(fps));
                        }
                    }
                    fresh |= composed.preview.is_some_and(|new| {
                        let old = inner.preview.lock()[ix(canvas)].replace(new.clone());
                        !old.is_some_and(|old| old.same(&new))
                    });
                }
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

    /// Un destino que pide otra frecuencia (Instagram, 44,1 kHz) necesita una
    /// codificación de audio más.
    fn add_audio_rate(&self, dest: &Destination) {
        let rate = dest.platform.audio_rate();
        let guard = self.inner.session.lock();
        let Some((session, track)) = guard.as_ref().and_then(|s| Some((s, s.streams().next()?.1))) else { return };
        if rate == 48_000 {
            return;
        }
        let fan = session.audio.clone();
        if let Err(e) = self.inner.mixer.add_rate(rate, track.info.audio_kbps, Box::new(move |pkt| fan.push(&pkt))) {
            log::warn!("Sin audio a {rate} Hz: {e:#}");
        }
    }

    pub fn add_destination(&self, dest: &Destination, config: &Config) -> Result<()> {
        let canvas = config.dest_canvas(dest);
        let dest = dest.for_stream();
        let running = self.inner.session.lock().as_ref().is_some_and(|s| {
            s.streams().any(|(c, t)| c == canvas && t.hub.broadcaster.read().is_some())
        });
        if !running {
            // El primero de su lienzo con la emisión ya en marcha: arranca su codificador.
            if !self.is_streaming() {
                return Ok(());
            }
            super::rtmp::parse_url(&dest.server).map_err(|e| anyhow::anyhow!("{}: {e}", dest.name))?;
            return self.start_broadcast(config, canvas, std::slice::from_ref(&dest));
        }
        self.add_audio_rate(&dest);
        if let Some((_, track)) = self.inner.session.lock().as_ref().and_then(|s| s.streams().find(|(c, _)| *c == canvas))
            && let Some(b) = track.hub.broadcaster.write().as_mut()
        {
            b.add(&dest);
        }
        Ok(())
    }

    pub fn remove_destination(&self, id: u64) {
        let mut emptied = None;
        if let Some(session) = self.inner.session.lock().as_ref() {
            for (canvas, track) in session.streams() {
                let mut broadcaster = track.hub.broadcaster.write();
                let Some(b) = broadcaster.as_mut() else { continue };
                // El vertical sin destinos deja de codificarse; el principal sigue hasta parar.
                if b.remove(id) && canvas == Canvas::Vertical && b.is_empty() {
                    emptied = broadcaster.take();
                }
            }
        }
        if let Some(b) = emptied {
            b.stop();
            self.end_idle_session();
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
        let mut requested = false;
        for (_, track) in session.streams() {
            requested |= track.hub.broadcaster.read().as_ref().is_some_and(|b| b.resync(cutoff));
        }
        if requested {
            self.inner.mixer.resync(now);
        }
        requested
    }

    pub fn stop_stream(&self) {
        let Some(started) = self.inner.stream_started.lock().take() else { return };
        self.stop_broadcasts();
        log::info!("Emisión detenida tras {} s", started.elapsed().as_secs());
    }

    /// Graba el lienzo principal en MP4 (H.264 + AAC) en la carpeta de los
    /// ajustes, con un codificador propio o, con la calidad «Igual que la
    /// emisión», con el de la emisión. Con el lienzo vertical y su grabación
    /// activados, el vertical va a un segundo archivo, al lado («… vertical.mp4»).
    pub fn start_record(&self, config: &Config) -> Result<PathBuf> {
        if !self.inner.running.load(Ordering::Relaxed) {
            bail!(tr("Joelive se está cerrando", "Joelive is closing"));
        }
        if let Some(path) = self.inner.last_record_path.lock().clone().filter(|_| self.is_recording()) {
            return Ok(path);
        }
        let (path, error) = self.record_canvas(config, Canvas::Main, None)?;
        let mut errors = vec![error];
        if config.vertical.enabled && config.vertical.record {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let upright = path.with_file_name(format!("{stem} vertical.mp4"));
            match self.record_canvas(config, Canvas::Vertical, Some(upright)) {
                Ok((upright, error)) => {
                    errors.push(error);
                    log::info!("Grabando el vertical en {}", upright.display());
                }
                Err(e) => {
                    // Una sin la otra no es lo que se pidió: se para la ya arrancada.
                    self.stop_record();
                    return Err(e.context(tr("No se pudo grabar el lienzo vertical", "Could not record the vertical canvas")));
                }
            }
        }
        *self.inner.last_record_errors.lock() = errors;
        *self.inner.record_started.lock() = Some(Instant::now());
        *self.inner.record_pauses.lock() = Default::default();
        *self.inner.last_record_path.lock() = Some(path.clone());
        log::info!("Grabando en {}", path.display());
        Ok(path)
    }

    /// Pone un grabador a un lienzo: en `path` o, sin él, en un archivo nuevo.
    fn record_canvas(&self, config: &Config, canvas: Canvas, path: Option<PathBuf>) -> Result<(PathBuf, RecordError)> {
        let workers = &self.inner.output_workers;
        let video = if self.inner.session.lock().is_some() { self.inner.video.lock().clone() } else { config.video.clone() };
        let (size, stream_kbps, own_slot) = match canvas {
            Canvas::Main => ((video.width, video.height), config.output.video_bitrate_kbps, Slot::Record),
            Canvas::Vertical => {
                ((config.vertical.width, config.vertical.height), config.stream_bitrate(canvas), Slot::RecordVertical)
            }
        };
        // Sin calidad propia va con el codificador de la emisión (que, si no está
        // en marcha, arranca al bitrate de la emisión).
        let (slot, kbps) = match config.output.record_quality.bitrate_kbps(size.0, size.1, video.fps) {
            Some(kbps) => (own_slot, kbps),
            None => (Slot::of(canvas), stream_kbps),
        };
        self.with_track(config, slot, kbps, |hub, info, request_keyframe| {
            let headers = hub.headers.lock().clone();
            let recorder =
                Recorder::start_as(&config.output.record_dir, path, copy_info(info), headers, request_keyframe.clone(), workers)?;
            let out = (recorder.path.clone(), recorder.error.clone());
            *hub.recorder.write() = Some(recorder);
            hub.sync_headers();
            Ok(out)
        })
    }

    /// Pausa o reanuda la grabación: el archivo sigue siendo uno, sin el trozo de en medio.
    pub fn set_record_paused(&self, paused: bool) {
        if !self.is_recording() || self.is_record_paused() == paused {
            return;
        }
        let guard = self.inner.session.lock();
        let tracks: Vec<&Track> =
            guard.iter().flat_map(|s| s.tracks()).filter(|t| t.hub.recorder.read().is_some()).collect();
        if tracks.is_empty() {
            return;
        }
        for track in &tracks {
            if let Some(recorder) = track.hub.recorder.read().as_ref() {
                recorder.set_paused(paused);
            }
        }
        let mut pauses = self.inner.record_pauses.lock();
        if paused {
            pauses.1 = Some(Instant::now());
            log::info!("Grabación en pausa");
        } else {
            let last = pauses.1.take().map_or(Duration::ZERO, |since| since.elapsed());
            pauses.0 += last;
            // Se sigue en un keyframe: se pide ya para no perder el principio.
            for track in &tracks {
                (track.request_keyframe)(None, super::video_encoder::KeyframeNeed::Now);
            }
            log::info!("Grabación reanudada");
        }
    }

    pub fn is_record_paused(&self) -> bool {
        self.inner.record_pauses.lock().1.is_some()
    }

    /// Para la grabación y devuelve el archivo del lienzo principal.
    pub fn stop_record(&self) -> Option<PathBuf> {
        // Primero el principal: su archivo es el que se devuelve.
        let hubs: Vec<_> = self
            .inner
            .session
            .lock()
            .as_ref()
            .map(|s| {
                [&s.record, &s.stream, &s.record_vertical, &s.vertical].into_iter().flatten().map(|t| t.hub.clone()).collect()
            })
            .unwrap_or_default();
        // Al soltar el grabador se cierra su canal: su hilo drena la cola y cierra el MP4.
        let paths: Vec<PathBuf> = hubs.iter().filter_map(|h| h.recorder.write().take()).map(|r| r.path).collect();
        *self.inner.record_started.lock() = None;
        *self.inner.record_pauses.lock() = Default::default();
        self.end_idle_session();
        paths.into_iter().next()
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
            mic_leveling: mixer.mic.leveling_db(),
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
            let (paused, since) = *self.inner.record_pauses.lock();
            stats.recording = true;
            stats.record_paused = since.is_some();
            stats.record_secs =
                started.elapsed().saturating_sub(paused + since.map_or(Duration::ZERO, |s| s.elapsed())).as_secs();
        }
        stats.replaying = self.inner.replay_opening.load(Ordering::Relaxed) || self.inner.replay.lock().is_some();
        stats.record_error = self.inner.last_record_errors.lock().iter().find_map(|e| e.lock().clone());
        if let Some(session) = self.inner.session.lock().as_ref() {
            for track in session.tracks() {
                if let Some(r) = track.hub.recorder.read().as_ref() {
                    stats.record_bytes += r.bytes.load(Ordering::Relaxed);
                }
            }
            if let Some(track) = session.stream.as_ref().or(session.record.as_ref()).or(session.vertical.as_ref()) {
                stats.frames_encoded = track.encoder.frames_encoded.load(Ordering::Relaxed);
            }
            for (canvas, track) in session.streams() {
                let broadcaster = track.hub.broadcaster.read();
                let Some(b) = broadcaster.as_ref() else { continue };
                stats.bitrates.push(CanvasBitrate {
                    canvas,
                    current: track.encoder.bitrate_kbps(),
                    target: track.info.video_kbps,
                });
                stats.dests.extend(b.statuses().iter().map(|s| DestStats {
                    id: s.id,
                    state: Some(s.state()),
                    kbps: s.kbps.load(Ordering::Relaxed),
                    dropped_frames: s.dropped_frames.load(Ordering::Relaxed),
                    total_frames: s.total_frames.load(Ordering::Relaxed),
                }));
            }
            stats.total_kbps = stats.dests.iter().map(|d| d.kbps).sum();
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
        self.inner.browsers.lock().clear();
        *self.inner.alert_media.lock() = None;
        self.stop_replay();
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

    fn has_vertical(&self) -> bool {
        self.vertical.lock().is_some()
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
/// Los segundos de la fuente «Repetición» más larga (0 si no hay ninguna).
fn longest_replay(scenes: &[Scene]) -> u32 {
    let secs = scenes.iter().flat_map(|s| &s.sources).map(|s| match &s.kind {
        SourceKind::Replay(r) => r.secs,
        _ => 0,
    });
    secs.max().unwrap_or(0)
}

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
