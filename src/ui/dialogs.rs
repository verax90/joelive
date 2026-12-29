//! Diálogos: añadir fuente, selector de pantalla/ventana/cámara, propiedades y renombrar.

use super::main_view::{Devices, MainView};
use super::{AppIcon, dropdown, palette, parse_hex_color, pick_path};
use crate::config::{
    BROWSER_FPS, BrowserSource, COUNTDOWN_MAX_SECS, ChatBackground, ChatFeed, ChatPlatforms, ChatPreset, Countdown,
    CountdownFont, CountdownFormat, CountdownState, CountdownWeight, Crop, Effects, Look, Mask, Platform, Source, SourceKind,
    ReplaySource, TwitchAlertStyle, Visualizer, VisualizerStyle, now_ms,
};
use crate::engine::devices::{self, CameraModes, DeviceInfo, DisplayInfo};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum NewSource {
    Display,
    Window,
    Camera,
    Image,
    Video,
    Text,
    Color,
    Countdown,
    LowerThird,
    NowPlaying,
    Weather,
    LastFollower,
    LastSubscriber,
    Visualizer,
    Replay,
    ChatFeed,
    Chat,
    Browser,
    TwitchAlerts,
}

/// Una opción del selector: título, detalle y la fuente que crearía.
#[derive(Clone)]
struct Choice {
    title: String,
    detail: String,
    name: String,
    kind: SourceKind,
}

pub fn add_source(m: &mut MainView, kind: NewSource, window: &mut Window, cx: &mut Context<MainView>) {
    match kind {
        NewSource::Text => {
            let text = SourceKind::Text { text: tr("Texto", "Text").into(), size: 96., rgb: 0xFFFFFF };
            let id = m.add_source(tr("Texto", "Text").into(), text, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Color => {
            let id = m.add_source("Color".into(), SourceKind::Color { rgb: 0x7C6CFF }, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Countdown => {
            let id = m.add_source(tr("Cuenta atrás", "Countdown").into(), SourceKind::Countdown(Countdown::default()), cx);
            // La caja pasa de la estimación al tamaño real del texto, centrada.
            m.countdown_actual_size(id, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::LowerThird => {
            let kind = SourceKind::LowerThird(crate::config::LowerThird::default());
            let id = m.add_source(tr("Rótulo", "Lower third").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::NowPlaying => {
            let kind = SourceKind::NowPlaying(crate::config::LowerThird::now_playing());
            let id = m.add_source(tr("Ahora suena", "Now playing").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Weather => {
            let id = m.add_source(tr("El tiempo", "Weather").into(), SourceKind::Weather(crate::config::LowerThird::weather()), cx);
            edit_source(m, id, window, cx);
        }
        NewSource::LastFollower => {
            let kind = SourceKind::LastFollower(crate::config::LowerThird::now_playing());
            let id = m.add_source(tr("Último seguidor", "Latest follower").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::LastSubscriber => {
            let kind = SourceKind::LastSubscriber(crate::config::LowerThird::now_playing());
            let id = m.add_source(tr("Último suscriptor", "Latest subscriber").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Replay => {
            let id = m.add_source(tr("Repetición", "Replay").into(), SourceKind::Replay(ReplaySource::default()), cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Visualizer => {
            let kind = SourceKind::Visualizer(Visualizer::default());
            let id = m.add_source(tr("Visualizador", "Visualizer").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        NewSource::ChatFeed => {
            let id = m.add_source("Chat".into(), SourceKind::ChatFeed(ChatFeed::default()), cx);
            edit_source(m, id, window, cx);
        }
        NewSource::TwitchAlerts => {
            let kind = SourceKind::TwitchAlerts(TwitchAlertStyle::default());
            let id = m.add_source(tr("Alertas de Twitch", "Twitch alerts").into(), kind, cx);
            edit_source(m, id, window, cx);
        }
        // Se ve al elegir un mensaje en el panel de chat.
        NewSource::Chat => {
            m.add_source(tr("Chat individual", "Chat message").into(), SourceKind::Chat(Default::default()), cx);
        }
        NewSource::Browser => {
            // La página, del tamaño del lienzo que se edita.
            let (width, height) = m.canvas();
            let browser = BrowserSource { width, height, ..BrowserSource::default() };
            let id = m.add_source(tr("Navegador", "Browser").into(), SourceKind::Browser(browser), cx);
            edit_source(m, id, window, cx);
        }
        NewSource::Image => {
            let path = pick_path(cx, false, tr("Añadir imagen", "Add image"));
            cx.spawn(async move |this, cx| {
                let Some(path) = path.await else { return };
                let name = name_from_file(&path, tr("Imagen", "Image"));
                let kind = SourceKind::Image { path: path.to_string_lossy().to_string() };
                this.update(cx, |m, cx| {
                    m.add_source(name, kind, cx);
                })
                .ok();
            })
            .detach();
        }
        NewSource::Video => {
            let path = pick_path(cx, false, tr("Añadir vídeo", "Add video"));
            cx.spawn_in(window, async move |this, cx| {
                let Some(path) = path.await else { return };
                this.update_in(cx, |m, window, cx| {
                    if !is_supported_video(&path) {
                        window.push_notification(
                            Notification::warning(tr(
                                if cfg!(target_os = "linux") { "No parece un vídeo que Joelive pueda abrir. Prueba con MP4, MKV o WebM." } else { "macOS sólo reproduce MP4, MOV y M4V. Convierte el archivo a uno de esos formatos." },
                                if cfg!(target_os = "linux") { "This doesn't look like a video Joelive can open. Try MP4, MKV or WebM." } else { "macOS only plays MP4, MOV and M4V. Convert the file to one of those formats." },
                            ))
                            .title(tr("Formato de vídeo no compatible", "Unsupported video format")),
                            cx,
                        );
                        return;
                    }
                    let name = name_from_file(&path, tr("Vídeo", "Video"));
                    let kind = SourceKind::Video { path: path.to_string_lossy().to_string(), looping: true, muted: false };
                    m.add_source(name, kind, cx);
                })
                .ok();
            })
            .detach();
        }
        NewSource::Display | NewSource::Window | NewSource::Camera => {
            if kind != NewSource::Camera && !devices::screen_permission() {
                devices::request_screen_permission();
                window.push_notification(
                    Notification::warning(tr(
                        "Activa Joelive en Ajustes del Sistema → Privacidad y seguridad → Grabación de pantalla y audio del sistema, y vuelve a abrir la app.",
                        "Turn on Joelive in System Settings → Privacy & Security → Screen & System Audio Recording, then reopen the app.",
                    ))
                    .title(tr("Falta el permiso de grabación de pantalla", "Screen recording permission missing"))
                    .autohide(false),
                    cx,
                );
                return;
            }
            if m.enumerating_devices {
                return;
            }
            m.enumerating_devices = true;
            // La enumeración puede tardar: se hace fuera del hilo de UI.
            let load = cx.background_spawn(async move { Devices::load(kind) });
            cx.spawn_in(window, async move |this, cx| {
                let found = load.await;
                this.update_in(cx, |m, window, cx| {
                    m.enumerating_devices = false;
                    pick_device(m, kind, found, window, cx);
                })
                .ok();
            })
            .detach();
        }
    }
}

/// Nombre de una fuente de archivo: el del archivo, sin extensión.
fn name_from_file(path: &std::path::Path, fallback: &str) -> String {
    path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(fallback.into())
}

/// Contenedores que AVFoundation sabe abrir.
fn is_supported_video(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "qt" | "3gp" | "3g2")
        // GStreamer abre también estos.
        || (cfg!(target_os = "linux") && matches!(ext.as_str(), "mkv" | "webm" | "avi" | "ogv" | "mpg" | "mpeg" | "ts"))
}

/// Una pantalla tal y como se ofrece para elegirla.
#[derive(Clone, Debug, PartialEq)]
struct ScreenOption {
    id: u32,
    uuid: Option<String>,
    title: String,
    detail: String,
}

impl ScreenOption {
    /// Es la pantalla de una fuente: por su UUID si lo tiene (el id cambia al
    /// apagarse y volver) y, si no, por su id.
    fn is(&self, display_id: u32, uuid: Option<&str>) -> bool {
        match (uuid, &self.uuid) {
            (Some(wanted), Some(mine)) => wanted.eq_ignore_ascii_case(mine),
            _ => self.id == display_id,
        }
    }
}

/// Pantallas con el nombre que les da macOS. Llamar en el hilo de UI.
fn screen_options(displays: &[DisplayInfo]) -> Vec<ScreenOption> {
    label_screens(displays, &devices::display_names(), devices::main_display_id())
}

/// Sin nombre conocido se numeran; dos monitores del mismo modelo se distinguen por número.
fn label_screens(displays: &[DisplayInfo], names: &HashMap<u32, String>, main: u32) -> Vec<ScreenOption> {
    let titles: Vec<String> = displays
        .iter()
        .enumerate()
        .map(|(ix, d)| names.get(&d.id).cloned().unwrap_or_else(|| trf!("Pantalla {}", "Screen {}", ix + 1)))
        .collect();
    displays
        .iter()
        .enumerate()
        .map(|(ix, d)| {
            let title = &titles[ix];
            let title = if titles.iter().filter(|t| *t == title).count() > 1 {
                let n = titles[..ix].iter().filter(|t| *t == title).count() + 1;
                format!("{title} ({n})")
            } else {
                title.clone()
            };
            let (w, h) = (d.width, d.height);
            let detail = if d.id == main {
                trf!("{w}×{h} puntos · principal", "{w}×{h} points · main")
            } else {
                trf!("{w}×{h} puntos", "{w}×{h} points")
            };
            let uuid = (!d.uuid.is_empty()).then(|| d.uuid.clone());
            ScreenOption { id: d.id, uuid, title, detail }
        })
        .collect()
}

fn pick_device(m: &mut MainView, kind: NewSource, found: Devices, window: &mut Window, cx: &mut Context<MainView>) {
    let (title, empty, choices): (&'static str, &'static str, Vec<Choice>) = match kind {
        NewSource::Display => (
            tr("Captura de pantalla", "Screen capture"),
            tr("No se encontró ninguna pantalla activa.", "No active screen found."),
            screen_options(&found.shareable.displays)
                .into_iter()
                .map(|d| Choice {
                    name: d.title.clone(),
                    title: d.title,
                    detail: d.detail,
                    kind: SourceKind::Display { display_id: d.id, show_cursor: true, uuid: d.uuid },
                })
                .collect(),
        ),
        NewSource::Window => (
            tr("Captura de ventana", "Window capture"),
            tr("No hay ventanas disponibles para capturar.", "No windows available to capture."),
            found
                .shareable
                .windows
                .iter()
                .map(|w| Choice {
                    title: if w.title.is_empty() { w.app.clone() } else { w.title.clone() },
                    detail: format!("{} · {}×{}", w.app, w.width, w.height),
                    name: if w.title.is_empty() { w.app.clone() } else { format!("{} — {}", w.app, w.title) },
                    kind: SourceKind::Window { window_id: w.id, title: w.title.clone() },
                })
                .collect(),
        ),
        _ => (
            tr("Cámara", "Camera"),
            tr("No se encontró ninguna cámara.", "No camera found."),
            found
                .cameras
                .iter()
                .map(|c| Choice {
                    title: c.name.clone(),
                    detail: tr("Dispositivo de vídeo", "Video device").into(),
                    name: c.name.clone(),
                    kind: SourceKind::Camera { device_id: c.id.clone() },
                })
                .collect(),
        ),
    };
    // Con una sola opción no hace falta preguntar.
    if kind == NewSource::Display && choices.len() == 1 {
        let Some(choice) = choices.into_iter().next() else { return };
        let id = m.add_source(choice.name, choice.kind, cx);
        m.fit_to_canvas(id, cx);
        return;
    }
    let main = cx.entity().downgrade();
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme();
        let rows = choices.iter().enumerate().map(|(ix, choice)| {
            let (main, choice2) = (main.clone(), choice.clone());
            v_flex()
                .id(("choice", ix))
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|s| s.bg(palette::row_hover()))
                .on_click(move |_, window, cx| {
                    let choice = choice2.clone();
                    main.update(cx, |m, cx| {
                        let fit = !matches!(choice.kind, SourceKind::Camera { .. });
                        let id = m.add_source(choice.name, choice.kind, cx);
                        if fit {
                            m.fit_to_canvas(id, cx);
                        }
                    })
                    .ok();
                    window.close_dialog(cx);
                })
                .child(div().text_sm().truncate().child(choice.title.clone()))
                .child(div().text_xs().truncate().text_color(theme.muted_foreground).child(choice.detail.clone()))
        });
        dialog.title(title).w(px(520.)).child(
            v_flex()
                .max_h(px(420.))
                .gap_0p5()
                .overflow_y_scrollbar()
                .when(choices.is_empty(), |el| {
                    el.child(div().p_3().text_sm().text_color(theme.muted_foreground).child(empty))
                })
                .children(rows),
        )
    });
}

pub fn rename_scene(m: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let scene_id = m.config.active_scene().id;
    let current = m.config.active_scene().name.clone();
    let input = cx.new(|cx| InputState::new(window, cx).default_value(current).placeholder(tr("Nombre de la escena", "Scene name")));
    let main = cx.entity().downgrade();
    // Tras abrirse: el diálogo se queda el foco al aparecer, y hay que poder escribir sin hacer clic.
    let focus = input.clone();
    cx.defer_in(window, move |_, window, cx| focus.update(cx, |state, cx| state.focus(window, cx)));
    window.open_dialog(cx, move |dialog, _, _| {
        let (input2, main) = (input.clone(), main.clone());
        dialog
            .title(tr("Renombrar escena", "Rename scene"))
            .w(px(420.))
            .child(Input::new(&input))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                    .child(DialogAction::new().child(Button::new("rename-ok").primary().label(tr("Renombrar", "Rename")))),
            )
            .on_ok(move |_, _, cx| {
                let name = input2.read(cx).value().to_string();
                main.update(cx, |m, cx| m.rename_scene_by_id(scene_id, name, cx)).ok();
                true
            })
    });
}

/// Pide un nombre y lo entrega a `apply`.
#[cfg(target_os = "linux")]
pub fn ask_name(
    title: &'static str, placeholder: &'static str, current: String, confirm: &'static str, window: &mut Window,
    cx: &mut Context<MainView>, apply: fn(&mut MainView, String, &mut Window, &mut Context<MainView>),
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(current).placeholder(placeholder));
    let main = cx.entity().downgrade();
    // Tras abrirse: el diálogo se queda el foco al aparecer, y hay que poder escribir sin hacer clic.
    let focus = input.clone();
    cx.defer_in(window, move |_, window, cx| focus.update(cx, |state, cx| state.focus(window, cx)));
    window.open_dialog(cx, move |dialog, _, _| {
        let (input2, main) = (input.clone(), main.clone());
        dialog
            .title(title)
            .w(px(420.))
            .child(Input::new(&input))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|b: Button| b.label(tr("Cancelar", "Cancel"))))
                    .child(DialogAction::new().child(Button::new("name-ok").primary().label(confirm))),
            )
            .on_ok(move |_, window, cx| {
                let name = input2.read(cx).value().to_string();
                main.update(cx, |m, cx| apply(m, name, window, cx)).ok();
                true
            })
    });
}

// ---------- Propiedades de una fuente ----------

struct SourceEditor {
    main: WeakEntity<MainView>,
    source_id: u64,
    name: Entity<InputState>,
    text: Option<Entity<InputState>>,
    /// Rótulo: su subtítulo (el título va en `text` y la barra en `color`).
    subtitle: Option<Entity<InputState>>,
    font_size: Option<Entity<InputState>>,
    color: Option<Entity<InputState>>,
    /// Visualizador: el color de los agudos (el de los graves va en `color`) y cuántas barras.
    end_color: Option<Entity<InputState>>,
    bars: Option<Entity<InputState>>,
    path: Option<Entity<InputState>>,
    rect: [Entity<InputState>; 4],
    /// Izquierda, arriba, derecha, abajo (píxeles de la imagen original).
    crop: Option<[Entity<InputState>; 4]>,
    opacity: Entity<SliderState>,
    countdown: Option<CountdownFields>,
    /// Este diálogo no oscurece el preview.
    _bare: super::BareDialog,
    browser: Option<BrowserFields>,
    effects: Option<EffectsFields>,
    /// Pantallas entre las que elegir (fuente de pantalla); `None` mientras se buscan.
    screens: Option<Vec<ScreenOption>>,
    _screens_task: Option<Task<()>>,
    cameras: Option<Rc<[DeviceInfo]>>,
    cameras_task: Option<Task<()>>,
    /// Formatos de la cámara elegida (su id y lo leído; `None` mientras se leen).
    camera_modes: Option<(String, CameraModes)>,
    /// Cámara cuyos formatos se están leyendo (y releyendo) ahora.
    camera_modes_for: Option<String>,
    _camera_modes_task: Option<Task<()>>,
    chat: Option<ChatFields>,
    alerts: Option<AlertFields>,
    /// Repinta el editor mientras está abierto para que el tiempo restante avance.
    _ticker: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// Campos de la fuente de navegador. Se aplican al pulsar Intro o salir del
/// campo: cada cambio recarga la página.
struct BrowserFields {
    url: Entity<InputState>,
    size: [Entity<InputState>; 2],
    css: Entity<InputState>,
    volume: Entity<SliderState>,
}

/// Campos numéricos y de color de los efectos (el resto son interruptores).
struct EffectsFields {
    radius: Entity<InputState>,
    border_width: Entity<InputState>,
    border_color: Entity<InputState>,
    /// Brillo, contraste, saturación y temperatura (-1 a 1).
    adjust: [Entity<SliderState>; 4],
    /// Cuánto se desenfoca el fondo (0 a 1).
    blur: Entity<SliderState>,
    /// Nitidez, viñeta y tolerancia del croma (0 a 1).
    extra: [Entity<SliderState>; 3],
    chroma_color: Entity<InputState>,
}

/// Campos de la fuente «Chat» (el resto son menús e interruptores).
struct ChatFields {
    size: Entity<InputState>,
    rgb: Entity<InputState>,
    name_rgb: Entity<InputState>,
    gap: Entity<InputState>,
    bg_rgb: Entity<InputState>,
    bg_radius: Entity<InputState>,
    bg_opacity: Entity<SliderState>,
}

impl ChatFields {
    /// Vuelca los campos válidos; los inválidos no tocan el valor actual.
    fn apply_to(&self, feed: &mut ChatFeed, cx: &App) {
        let number = |state: &Entity<InputState>, value: &mut f32, range: std::ops::RangeInclusive<f32>| {
            let text = state.read(cx).value().trim().replace(',', ".");
            if let Some(v) = text.parse().ok().filter(|v| range.contains(v)) {
                *value = v;
            }
        };
        number(&self.size, &mut feed.size, 8.0..=400.0);
        number(&self.gap, &mut feed.gap, 0.0..=500.0);
        number(&self.bg_radius, &mut feed.bg_radius, 0.0..=1000.0);
        let color = |state: &Entity<InputState>, value: &mut u32| {
            if let Some(v) = parse_hex_color(&state.read(cx).value()) {
                *value = v;
            }
        };
        color(&self.rgb, &mut feed.rgb);
        color(&self.bg_rgb, &mut feed.bg_rgb);
        if let Some(rgb) = &mut feed.name_rgb {
            color(&self.name_rgb, rgb);
        }
        feed.bg_opacity = self.bg_opacity.read(cx).value().start().clamp(0., 1.);
    }
}

/// Campos de la fuente «Alertas de Twitch» (el resto son menús e interruptores).
struct AlertFields {
    size: Entity<InputState>,
    rgb: Entity<InputState>,
    bg_rgb: Entity<InputState>,
    bg_opacity: Entity<SliderState>,
    duration: Entity<InputState>,
    sound_path: Entity<InputState>,
    media_path: Entity<InputState>,
}

impl AlertFields {
    /// Vuelca los campos válidos; los inválidos no tocan el valor actual.
    fn apply_to(&self, style: &mut TwitchAlertStyle, cx: &App) {
        let read = |state: &Entity<InputState>| state.read(cx).value().trim().replace(',', ".");
        if let Some(v) = read(&self.size).parse::<f32>().ok().filter(|v| (8.0..=400.0).contains(v)) {
            style.size = v;
        }
        if let Some(v) = read(&self.duration).parse::<u32>().ok().filter(|v| TwitchAlertStyle::DURATION_SECS.contains(v)) {
            style.duration_secs = v;
        }
        if let Some(v) = parse_hex_color(&read(&self.rgb)) {
            style.rgb = v;
        }
        if let Some(v) = parse_hex_color(&read(&self.bg_rgb)) {
            style.bg_rgb = v;
        }
        style.bg_opacity = self.bg_opacity.read(cx).value().start().clamp(0., 1.);
        style.sound_path = self.sound_path.read(cx).value().trim().to_string();
        style.media_path = self.media_path.read(cx).value().trim().to_string();
    }
}

/// Campos propios de la cuenta atrás (tamaño y color de letra usan los comunes).
struct CountdownFields {
    /// Horas, minutos y segundos.
    duration: [Entity<InputState>; 3],
    prefix: Entity<InputState>,
    end_text: Entity<InputState>,
    bg_color: Entity<InputState>,
    bg_radius: Entity<InputState>,
    bg_padding: Entity<InputState>,
    bg_opacity: Entity<SliderState>,
}

/// Valores leídos de los campos; los inválidos (`None`) no tocan el valor actual.
struct CountdownInput {
    duration: Option<u64>,
    size: Option<f32>,
    rgb: Option<u32>,
    prefix: String,
    end_text: String,
    bg_rgb: Option<u32>,
    bg_radius: Option<f32>,
    bg_padding: Option<f32>,
    bg_opacity: f32,
}

impl CountdownInput {
    fn apply_to(self, c: &mut Countdown) {
        if let Some(secs) = self.duration {
            c.duration_secs = secs;
        }
        let style = &mut c.style;
        if let Some(v) = self.size.filter(|v| (4.0..=2000.0).contains(v)) {
            style.size = v;
        }
        if let Some(v) = self.rgb {
            style.rgb = v;
        }
        style.prefix = self.prefix;
        style.end_text = self.end_text;
        if let Some(v) = self.bg_rgb {
            style.bg_rgb = v;
        }
        if let Some(v) = self.bg_radius.filter(|v| (0.0..=1000.0).contains(v)) {
            style.bg_radius = v;
        }
        if let Some(v) = self.bg_padding.filter(|v| (0.0..=1000.0).contains(v)) {
            style.bg_padding = v;
        }
        style.bg_opacity = self.bg_opacity.clamp(0., 1.);
    }
}

/// Horas, minutos y segundos (vacío = 0). `None` si algo no es un número o la
/// duración queda fuera de 1 s … 99:59:59.
fn parse_duration(fields: [String; 3]) -> Option<u64> {
    let mut total = 0u64;
    for (text, unit) in fields.iter().zip([3600u64, 60, 1]) {
        let text = text.trim();
        let value: u64 = if text.is_empty() { 0 } else { text.parse().ok()? };
        total = total.checked_add(value.checked_mul(unit)?)?;
    }
    (1..=COUNTDOWN_MAX_SECS).contains(&total).then_some(total)
}

impl SourceEditor {
    fn new(m: &MainView, id: u64, source: crate::config::Source, main: WeakEntity<MainView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        // Va cacheado (ver `measured`): se rehace al cambiar la app y una vez por
        // segundo, por el tamaño nativo de la fuente que informa el motor.
        if let Some(main) = main.upgrade() {
            subs.push(cx.observe(&main, |_, _, cx| cx.notify()));
        }
        subs.push(cx.observe(&m.ticker, |_, _, cx| cx.notify()));
        let mut bg_opacity = match &source.kind {
            SourceKind::Countdown(c) => Some(c.style.bg_opacity),
            SourceKind::ChatFeed(feed) => Some(feed.bg_opacity),
            SourceKind::TwitchAlerts(style) => Some(style.bg_opacity),
            _ => None,
        }
        .map(|value| {
            let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(value));
            subs.push(cx.subscribe_in(&slider, window, |this: &mut Self, _, _: &SliderEvent, window, cx| {
                this.apply(window, cx)
            }));
            slider
        });
        let mut slider = |min: f32, value: f32, cx: &mut Context<Self>| {
            let state = cx.new(|_| SliderState::new().min(min).max(1.).step(0.01).default_value(value));
            subs.push(cx.subscribe_in(&state, window, |this: &mut Self, _, _: &SliderEvent, window, cx| this.apply(window, cx)));
            state
        };
        let effect_sliders = source.kind.supports_effects().then(|| {
            let fx = &source.effects;
            let adjust = [fx.brightness, fx.contrast, fx.saturation, fx.temperature].map(|value| slider(-1., value, cx));
            let extra = [fx.sharpen, fx.vignette, fx.chroma_tolerance].map(|value| slider(0., value, cx));
            (adjust, slider(0., fx.blur, cx), extra)
        });
        let mut field = |value: String, placeholder: &'static str, cx: &mut Context<Self>| {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder));
            subs.push(cx.subscribe_in(&state, window, |this: &mut Self, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.apply(window, cx);
                }
            }));
            state
        };
        let name = field(source.name.clone(), tr("Nombre", "Name"), cx);
        let (mut text, mut font_size, mut color, mut path) = (None, None, None, None);
        let mut subtitle = None;
        let (mut end_color, mut bars) = (None, None);
        let (mut countdown, mut chat, mut alerts) = (None, None, None);
        let effects = effect_sliders.map(|(adjust, blur, extra)| {
            let fx = &source.effects;
            EffectsFields {
                radius: field(format!("{:.0}", fx.radius), "32", cx),
                border_width: field(format!("{:.0}", fx.border_width), "0", cx),
                border_color: field(format!("#{:06X}", fx.border_rgb), "#RRGGBB", cx),
                adjust,
                blur,
                extra,
                chroma_color: field(format!("#{:06X}", fx.chroma_rgb), "#RRGGBB", cx),
            }
        });
        match &source.kind {
            SourceKind::Text { text: t, size, rgb } => {
                text = Some(field(t.clone(), tr("Texto", "Text"), cx));
                font_size = Some(field(format!("{size:.0}"), tr("Tamaño", "Size"), cx));
                color = Some(field(format!("#{rgb:06X}"), "#RRGGBB", cx));
            }
            SourceKind::LowerThird(l) => {
                text = Some(field(l.title.clone(), tr("Título", "Title"), cx));
                subtitle = Some(field(l.subtitle.clone(), tr("Subtítulo (opcional)", "Subtitle (optional)"), cx));
                font_size = Some(field(format!("{:.0}", l.size), tr("Tamaño", "Size"), cx));
                color = Some(field(format!("#{:06X}", l.accent_rgb), "#RRGGBB", cx));
            }
            SourceKind::Weather(l) => {
                text = Some(field(l.title.clone(), tr("Ciudad o pueblo", "City or town"), cx));
                font_size = Some(field(format!("{:.0}", l.size), tr("Tamaño", "Size"), cx));
                color = Some(field(format!("#{:06X}", l.accent_rgb), "#RRGGBB", cx));
            }
            SourceKind::NowPlaying(l) | SourceKind::LastFollower(l) | SourceKind::LastSubscriber(l) => {
                font_size = Some(field(format!("{:.0}", l.size), tr("Tamaño", "Size"), cx));
                color = Some(field(format!("#{:06X}", l.accent_rgb), "#RRGGBB", cx));
            }
            SourceKind::Visualizer(v) => {
                color = Some(field(format!("#{:06X}", v.rgb), "#RRGGBB", cx));
                end_color = Some(field(format!("#{:06X}", v.end_rgb), "#RRGGBB", cx));
                bars = Some(field(v.bars.to_string(), "48", cx));
            }
            SourceKind::Color { rgb } => color = Some(field(format!("#{rgb:06X}"), "#RRGGBB", cx)),
            SourceKind::Image { path: p } | SourceKind::Video { path: p, .. } => {
                path = Some(field(p.clone(), tr("Ruta del archivo", "File path"), cx))
            }
            SourceKind::Countdown(c) => {
                let style = &c.style;
                font_size = Some(field(format!("{:.0}", style.size), tr("Tamaño", "Size"), cx));
                color = Some(field(format!("#{:06X}", style.rgb), "#RRGGBB", cx));
                let d = c.duration_secs;
                countdown = bg_opacity.take().map(|bg_opacity| CountdownFields {
                    duration: [
                        field((d / 3600).to_string(), "0", cx),
                        field(((d / 60) % 60).to_string(), "0", cx),
                        field((d % 60).to_string(), "0", cx),
                    ],
                    prefix: field(style.prefix.clone(), tr("Empezamos en", "Starting in"), cx),
                    end_text: field(style.end_text.clone(), tr("¡Empezamos! (vacío = se queda a cero)", "Starting now! (empty = stays at zero)"), cx),
                    bg_color: field(format!("#{:06X}", style.bg_rgb), "#RRGGBB", cx),
                    bg_radius: field(format!("{:.0}", style.bg_radius), "0", cx),
                    bg_padding: field(format!("{:.0}", style.bg_padding), "0", cx),
                    bg_opacity,
                });
            }
            SourceKind::ChatFeed(feed) => {
                chat = bg_opacity.take().map(|bg_opacity| ChatFields {
                    size: field(format!("{:.0}", feed.size), "28", cx),
                    rgb: field(format!("#{:06X}", feed.rgb), "#RRGGBB", cx),
                    name_rgb: field(format!("#{:06X}", feed.name_rgb.unwrap_or(feed.rgb)), "#RRGGBB", cx),
                    gap: field(format!("{:.0}", feed.gap), "0", cx),
                    bg_rgb: field(format!("#{:06X}", feed.bg_rgb), "#RRGGBB", cx),
                    bg_radius: field(format!("{:.0}", feed.bg_radius), "0", cx),
                    bg_opacity,
                });
            }
            SourceKind::TwitchAlerts(style) => {
                alerts = bg_opacity.take().map(|bg_opacity| AlertFields {
                    size: field(format!("{:.0}", style.size), "40", cx),
                    rgb: field(format!("#{:06X}", style.rgb), "#RRGGBB", cx),
                    bg_rgb: field(format!("#{:06X}", style.bg_rgb), "#RRGGBB", cx),
                    bg_opacity,
                    duration: field(style.duration_secs.to_string(), "8", cx),
                    sound_path: field(
                        style.sound_path.clone(),
                        tr("El de Joelive, o /ruta/a/un/sonido.mp3", "Joelive's own, or /path/to/a/sound.mp3"),
                        cx,
                    ),
                    media_path: field(
                        style.media_path.clone(),
                        tr("/ruta/a/una/imagen, GIF o vídeo (opcional)", "/path/to/an/image, GIF or video (optional)"),
                        cx,
                    ),
                });
            }
            _ => {}
        }
        let rect = [
            field(format!("{:.0}", source.x), "X", cx),
            field(format!("{:.0}", source.y), "Y", cx),
            field(format!("{:.0}", source.w), tr("Ancho", "Width"), cx),
            field(format!("{:.0}", source.h), tr("Alto", "Height"), cx),
        ];
        let c = source.crop;
        let crop = source.kind.supports_crop().then(|| {
            [
                field(format!("{:.0}", c.left), tr("Izquierda", "Left"), cx),
                field(format!("{:.0}", c.top), tr("Arriba", "Top"), cx),
                field(format!("{:.0}", c.right), tr("Derecha", "Right"), cx),
                field(format!("{:.0}", c.bottom), tr("Abajo", "Bottom"), cx),
            ]
        });
        let browser = match &source.kind {
            SourceKind::Browser(b) => {
                let volume =
                    cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(b.volume.min(100) as f32 / 100.));
                subs.push(cx.subscribe_in(&volume, window, |this: &mut Self, state, _: &SliderEvent, _, cx| {
                    let volume = (state.read(cx).value().start().clamp(0., 1.) * 100.).round() as u32;
                    this.change(cx, |source| match &mut source.kind {
                        SourceKind::Browser(b) if b.volume != volume => {
                            b.volume = volume;
                            true
                        }
                        _ => false,
                    });
                }));
                let mut page_field = |value: String, placeholder: &'static str, cx: &mut Context<Self>| {
                    let state = cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder));
                    subs.push(cx.subscribe_in(&state, window, |this: &mut Self, _, ev: &InputEvent, window, cx| {
                        if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            this.apply_browser(window, cx);
                        }
                    }));
                    state
                };
                Some(BrowserFields {
                    volume,
                    url: page_field(b.url.clone(), tr("https://… o /ruta/al/overlay.html", "https://… or /path/to/overlay.html"), cx),
                    size: [page_field(b.width.to_string(), "1920", cx), page_field(b.height.to_string(), "1080", cx)],
                    css: page_field(b.css.clone(), tr("CSS personalizado", "Custom CSS"), cx),
                })
            }
            _ => None,
        };
        let opacity = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(source.opacity));
        subs.push(cx.subscribe_in(&opacity, window, |this: &mut Self, _, _: &SliderEvent, window, cx| {
            this.apply(window, cx)
        }));
        let ticker = countdown.is_some().then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let alive = this.update(cx, |this, cx| {
                        let running = this
                            .main
                            .upgrade()
                            .and_then(|m| m.read(cx).source(this.source_id))
                            .is_some_and(|s| matches!(&s.kind, SourceKind::Countdown(c) if c.is_running(now_ms())));
                        if running {
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
        });
        // La enumeración puede tardar: se hace fuera del hilo de UI.
        let screens_task = matches!(source.kind, SourceKind::Display { .. }).then(|| {
            let load = cx.background_spawn(async { devices::list_shareable().displays });
            cx.spawn(async move |this, cx| {
                let displays = load.await;
                this.update(cx, |this, cx| {
                    this.screens = Some(screen_options(&displays));
                    cx.notify();
                })
                .ok();
            })
        });
        Self {
            main,
            source_id: id,
            name,
            text,
            subtitle,
            font_size,
            color,
            end_color,
            bars,
            path,
            rect,
            crop,
            opacity,
            countdown,
            _bare: super::BareDialog::new(),
            browser,
            effects,
            screens: None,
            _screens_task: screens_task,
            cameras: None,
            cameras_task: matches!(source.kind, SourceKind::Camera { .. }).then(|| Self::load_cameras(cx)),
            camera_modes: None,
            camera_modes_for: None,
            _camera_modes_task: None,
            chat,
            alerts,
            _ticker: ticker,
            _subs: subs,
        }
    }

    /// Vuelca los campos válidos a la fuente; los inválidos se ignoran sin tocar el valor actual.
    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = |state: &Entity<InputState>, cx: &App| state.read(cx).value().to_string();
        let number = |state: &Entity<InputState>, cx: &App| {
            read(state, cx).trim().replace(',', ".").parse::<f32>().ok().filter(|v| v.is_finite())
        };
        let name = read(&self.name, cx);
        let text = self.text.as_ref().map(|s| read(s, cx));
        let subtitle = self.subtitle.as_ref().map(|s| read(s, cx));
        let font_size = self.font_size.as_ref().and_then(|s| number(s, cx));
        let color = self.color.as_ref().and_then(|s| parse_hex_color(&read(s, cx)));
        let end_color = self.end_color.as_ref().and_then(|s| parse_hex_color(&read(s, cx)));
        let bars = self.bars.as_ref().and_then(|s| number(s, cx)).map(|v| v as u32).filter(|v| Visualizer::BARS.contains(v));
        let path = self.path.as_ref().map(|s| read(s, cx));
        let rect: Vec<Option<f32>> = self.rect.iter().map(|s| number(s, cx)).collect();
        let crop: Option<Vec<Option<f32>>> = self.crop.as_ref().map(|fields| {
            fields.iter().map(|s| number(s, cx).filter(|v| (0.0..=32768.0).contains(v))).collect()
        });
        let opacity = self.opacity.read(cx).value().start();
        let effect_fields = self.effects.as_ref().map(|f| {
            (number(&f.radius, cx), number(&f.border_width, cx), parse_hex_color(&read(&f.border_color, cx)))
        });
        let chroma_rgb = self.effects.as_ref().and_then(|f| parse_hex_color(&read(&f.chroma_color, cx)));
        let effect_sliders = self.effects.as_ref().map(|f| {
            let value = |s: &Entity<SliderState>| s.read(cx).value().start();
            (f.adjust.each_ref().map(value), value(&f.blur), f.extra.each_ref().map(value))
        });
        let countdown = self.countdown.as_ref().map(|f| CountdownInput {
            duration: parse_duration(f.duration.each_ref().map(|s| read(s, cx))),
            size: font_size,
            rgb: color,
            prefix: read(&f.prefix, cx),
            end_text: read(&f.end_text, cx),
            bg_rgb: parse_hex_color(&read(&f.bg_color, cx)),
            bg_radius: number(&f.bg_radius, cx),
            bg_padding: number(&f.bg_padding, cx),
            bg_opacity: f.bg_opacity.read(cx).value().start(),
        });
        let id = self.source_id;
        let chat = self.chat.as_ref();
        let alerts = self.alerts.as_ref();
        let recropped = self
            .main
            .update(cx, |m, cx| {
                // Posición y recorte del lienzo que se edita.
                let Some(current) = m.edit_source(id, |source| {
                    if !name.trim().is_empty() {
                        source.name = name.trim().to_string();
                    }
                    match &mut source.kind {
                        SourceKind::Text { text: t, size, rgb } => {
                            if let Some(text) = text {
                                *t = text;
                            }
                            if let Some(v) = font_size.filter(|v| (4.0..=2000.0).contains(v)) {
                                *size = v;
                            }
                            if let Some(c) = color {
                                *rgb = c;
                            }
                        }
                        SourceKind::Color { rgb } => {
                            if let Some(c) = color {
                                *rgb = c;
                            }
                        }
                        SourceKind::LowerThird(l)
                        | SourceKind::NowPlaying(l)
                        | SourceKind::Weather(l)
                        | SourceKind::LastFollower(l)
                        | SourceKind::LastSubscriber(l) => {
                            if let Some(text) = text {
                                l.title = text;
                            }
                            if let Some(text) = subtitle {
                                l.subtitle = text;
                            }
                            if let Some(v) = font_size.filter(|v| (8.0..=400.0).contains(v)) {
                                l.size = v;
                            }
                            if let Some(c) = color {
                                l.accent_rgb = c;
                            }
                        }
                        SourceKind::Visualizer(v) => {
                            v.rgb = color.unwrap_or(v.rgb);
                            v.end_rgb = end_color.unwrap_or(v.end_rgb);
                            v.bars = bars.unwrap_or(v.bars);
                        }
                        SourceKind::Image { path: p } | SourceKind::Video { path: p, .. } => {
                            if let Some(path) = path {
                                *p = path;
                            }
                        }
                        SourceKind::ChatFeed(feed) => {
                            if let Some(fields) = chat {
                                fields.apply_to(feed, cx);
                            }
                        }
                        SourceKind::TwitchAlerts(style) => {
                            if let Some(fields) = alerts {
                                fields.apply_to(style, cx);
                            }
                        }
                        _ => {}
                    }
                    if let Some(v) = rect[0].filter(|v| (-32768.0..=32768.0).contains(v)) {
                        source.x = v;
                    }
                    if let Some(v) = rect[1].filter(|v| (-32768.0..=32768.0).contains(v)) {
                        source.y = v;
                    }
                    if let Some(v) = rect[2].filter(|v| (1.0..=32768.0).contains(v)) {
                        source.w = v;
                    }
                    if let Some(v) = rect[3].filter(|v| (1.0..=32768.0).contains(v)) {
                        source.h = v;
                    }
                    source.opacity = opacity.clamp(0., 1.);
                    if let Some((radius, border, border_rgb)) = effect_fields {
                        let fx = &mut source.effects;
                        if let Some(v) = radius.filter(|v| (0.0..=2000.0).contains(v)) {
                            fx.radius = v;
                        }
                        if let Some(v) = border.filter(|v| (0.0..=500.0).contains(v)) {
                            fx.border_width = v;
                        }
                        if let Some(c) = border_rgb {
                            fx.border_rgb = c;
                        }
                    }
                    if let Some((adjust, blur, extra)) = effect_sliders {
                        let fx = &mut source.effects;
                        [fx.brightness, fx.contrast, fx.saturation, fx.temperature] = adjust.map(|v| v.clamp(-1., 1.));
                        fx.blur = blur.clamp(0., 1.);
                        [fx.sharpen, fx.vignette, fx.chroma_tolerance] = extra.map(|v| v.clamp(0., 1.));
                        if let Some(c) = chroma_rgb {
                            fx.chroma_rgb = c;
                        }
                    }
                    source.crop
                }) else {
                    return false;
                };
                // Los campos vacíos o inválidos conservan el valor actual.
                let crop = crop.map(|v| Crop {
                    left: v[0].unwrap_or(current.left),
                    top: v[1].unwrap_or(current.top),
                    right: v[2].unwrap_or(current.right),
                    bottom: v[3].unwrap_or(current.bottom),
                });
                // Cambiar el texto de una cuenta atrás puede redimensionar su caja.
                let (countdown_changed, resized) = match countdown {
                    Some(input) => m.edit_countdown_silent(id, |c| input.apply_to(c)),
                    None => (false, false),
                };
                let recropped = match crop.filter(|c| *c != current) {
                    Some(crop) => {
                        m.set_crop(id, crop, cx);
                        true
                    }
                    None => false,
                };
                if !recropped {
                    let _ = countdown_changed;
                    m.scene_changed(cx);
                }
                recropped || resized
            })
            .unwrap_or(false);
        // Recortar (o reajustar una cuenta atrás) mueve y redimensiona la caja:
        // los campos de geometría deben reflejarlo.
        if recropped {
            self.reload_rect(window, cx);
        }
        cx.notify();
    }

    /// Vuelca URL, tamaño y CSS a la fuente de navegador (recarga la página).
    fn apply_browser(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = &self.browser else { return };
        let read = |state: &Entity<InputState>, cx: &App| state.read(cx).value().trim().to_string();
        let size = |state: &Entity<InputState>, cx: &App| read(state, cx).parse::<u32>().ok().filter(|v| (16..=4096).contains(v));
        let (url, width, height, css) =
            (read(&fields.url, cx), size(&fields.size[0], cx), size(&fields.size[1], cx), read(&fields.css, cx));
        self.change(cx, |source| {
            let SourceKind::Browser(b) = &mut source.kind else { return false };
            let before = b.clone();
            b.url = url;
            b.width = width.unwrap_or(b.width);
            b.height = height.unwrap_or(b.height);
            b.css = css;
            *b != before
        });
    }

    /// Cambia la fuente guardada y repinta el editor. Sólo cuenta como cambio
    /// de la escena si `change` devuelve `true`.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Source) -> bool) {
        let id = self.source_id;
        self.main.update(cx, |m, cx| m.change_source(id, cx, change)).ok();
        cx.notify();
    }

    fn set_browser_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        self.change(cx, |source| match &mut source.kind {
            SourceKind::Browser(b) if b.fps != fps => {
                b.fps = fps;
                true
            }
            _ => false,
        });
    }

    /// Interruptores y menús de los efectos (los campos van por `apply`).
    fn update_effects(&mut self, edit: impl FnOnce(&mut Effects), cx: &mut Context<Self>) {
        self.change(cx, |source| {
            edit(&mut source.effects);
            true
        });
    }

    /// Cambios de la fuente «Chat» que no pasan por un campo de texto.
    fn update_chat(&mut self, edit: impl FnOnce(&mut ChatFeed), cx: &mut Context<Self>) {
        self.change(cx, |source| {
            let SourceKind::ChatFeed(feed) = &mut source.kind else { return false };
            edit(feed);
            true
        });
    }

    /// Cambios de la fuente «Alertas de Twitch» que no pasan por un campo de texto.
    fn update_alerts(&mut self, edit: impl FnOnce(&mut TwitchAlertStyle), cx: &mut Context<Self>) {
        self.change(cx, |source| {
            let SourceKind::TwitchAlerts(style) = &mut source.kind else { return false };
            edit(style);
            true
        });
    }

    fn alert_rows(&self, style: &TwitchAlertStyle, cx: &Context<Self>) -> Vec<Div> {
        let Some(f) = &self.alerts else { return Vec::new() };
        let app: &App = cx;
        let main = self.main.upgrade();
        let twitch = main.as_ref().and_then(|m| m.read(app).config.primary_destination(Platform::Twitch).cloned());
        // Sin codificador propio, Twitch recibe la misma señal que los demás.
        let warning = match &twitch {
            None => Some(tr("Añade un destino de Twitch en Ajustes → Emisión.", "Add a Twitch destination in Settings → Stream.")),
            Some(dest) if !dest.enhanced => {
                Some(tr(
                    "Activa Enhanced Broadcasting en el destino de Twitch: sin él, Twitch comparte la señal con los demás destinos y la alerta no llega.",
                    "Turn on Enhanced Broadcasting in the Twitch destination: without it, Twitch shares the same feed as the other destinations and the alert never reaches it.",
                ))
            }
            Some(_) => None,
        };
        let editor = cx.entity().downgrade();
        let fonts = CountdownFont::ALL.map(|v| (v.label().into(), v)).to_vec();
        let font = dropdown("alert-font", fonts, style.font, false, move |font, _, cx| {
            editor.update(cx, |this, cx| this.update_alerts(|style| style.font = font, cx)).ok();
        });
        let event = |id: &'static str, label: &'static str, on: bool, set: fn(&mut TwitchAlertStyle, bool)| {
            flag(id, on, cx, move |this, on, _, cx| this.update_alerts(|style| set(style, on), cx)).label(label)
        };
        let test = Button::new("alert-test").small().outline().label(tr("Probar alerta", "Test alert")).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                if let Some(main) = this.main.upgrade() {
                    let chat = main.read(cx).chat.clone();
                    chat.update(cx, |c, cx| c.test_twitch_alert(cx));
                }
            },
        ));
        vec![
            #[cfg(not(target_os = "linux"))]
            row(
                tr("Dónde", "Where"),
                v_flex()
                    .gap_1()
                    .child(hint(
                        tr(
                            "Sólo en la emisión de Twitch. En el preview se ve con un marco morado; el resto de destinos y la grabación no la reciben. Va siempre por encima de las demás fuentes.",
                            "Only on the Twitch stream. The preview shows it with a purple frame; other destinations and the recording don't get it. It always stays above the other sources.",
                        ),
                        app,
                    ))
                    .when_some(warning, |el, warning| el.child(div().text_xs().text_color(palette::warn()).child(warning))),
                app,
            ),
            row(
                tr("Avisar de", "Alert on"),
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_4()
                            .child(event("alert-follows", tr("Seguidores", "Followers"), style.follows, |s, on| s.follows = on))
                            .child(event("alert-cheers", "Bits", style.cheers, |s, on| s.cheers = on))
                            .child(event("alert-raids", "Raids", style.raids, |s, on| s.raids = on)),
                    )
                    .child(
                        h_flex()
                            .gap_4()
                            .child(event("alert-subs", tr("Suscripciones", "Subscriptions"), style.subscriptions, |s, on| s.subscriptions = on))
                            .child(event("alert-resubs", tr("Renovaciones", "Resubscriptions"), style.resubscriptions, |s, on| s.resubscriptions = on))
                            .child(event("alert-gifts", tr("Regalos", "Gifts"), style.gifts, |s, on| s.gifts = on)),
                    ),
                app,
            ),
            row(
                tr("Sonido", "Sound"),
                h_flex()
                    .gap_3()
                    .child(event("alert-sound", tr("Suena", "Plays"), style.sound, |s, on| s.sound = on))
                    .child(div().flex_1().child(Input::new(&f.sound_path))),
                app,
            ),
            #[cfg(target_os = "linux")]
            row(
                tr("Imagen", "Picture"),
                v_flex()
                    .gap_1()
                    .child(Input::new(&f.media_path))
                    .child(hint(
                        tr(
                            "Sale encima de la tarjeta mientras dura la alerta. Un vídeo suena en el directo; deja sitio de alto en la fuente.",
                            "Shown above the card while the alert lasts. A video plays its sound on stream; leave room for it in the source's height.",
                        ),
                        app,
                    )),
                app,
            ),
            row(
                tr("Letra", "Font"),
                h_flex().gap_2().child(font).child(div().w(px(110.)).flex_none().child(Input::new(&f.size).suffix(hint("px", app)))),
                app,
            ),
            color_row(tr("Texto", "Text"), &f.rgb, app),
            row(
                tr("Fondo", "Background"),
                v_flex().gap_2().child(color_input(&f.bg_rgb, app)).child(percent_slider(&f.bg_opacity, style.bg_opacity)),
                app,
            ),
            row(
                tr("Mensaje", "Message"),
                flag("alert-message", style.message, cx, |this, on, _, cx| this.update_alerts(|style| style.message = on, cx))
                    .label(tr("Lo que escribe al suscribirse", "What they write when subscribing")),
                app,
            ),
            row(tr("Duración", "Duration"), div().w(px(110.)).child(Input::new(&f.duration).suffix(hint("s", app))), app),
            row(
                tr("Prueba", "Test"),
                // El texto debajo: al lado no cabe y se cortaba.
                v_flex().gap_1().items_start().child(test).child(hint(
                    if cfg!(target_os = "linux") {
                        tr(
                            "Cada prueba enseña un tipo. Se ve en el preview; con el directo o la grabación en marcha no sale.",
                            "Each test shows one kind. Shown in the preview; not while streaming or recording.",
                        )
                    } else {
                        tr("Se ve en el preview; no se emite.", "Shown in the preview; not streamed.")
                    },
                    app,
                )),
                app,
            ),
        ]
    }

    fn set_chat_preset(&mut self, preset: ChatPreset, window: &mut Window, cx: &mut Context<Self>) {
        let mut feed = None;
        self.update_chat(
            |f| {
                *f = f.with_preset(preset);
                feed = Some(f.clone());
            },
            cx,
        );
        let (Some(fields), Some(feed)) = (&self.chat, feed) else { return };
        for (state, value) in [
            (&fields.rgb, format!("#{:06X}", feed.rgb)),
            (&fields.name_rgb, format!("#{:06X}", feed.name_rgb.unwrap_or(feed.rgb))),
            (&fields.gap, format!("{:.0}", feed.gap)),
            (&fields.bg_rgb, format!("#{:06X}", feed.bg_rgb)),
            (&fields.bg_radius, format!("{:.0}", feed.bg_radius)),
        ] {
            state.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        fields.bg_opacity.update(cx, |s, cx| s.set_value(feed.bg_opacity, window, cx));
    }

    fn chat_rows(&self, feed: &ChatFeed, cx: &Context<Self>) -> Vec<Div> {
        let Some(f) = &self.chat else { return Vec::new() };
        let app: &App = cx;
        let connected = self.main.upgrade().is_some_and(|m| m.read(app).has_chat_accounts());
        let presets = ChatFeed::PRESETS.into_iter().enumerate().map(|(i, (name, preset))| {
            let button = Button::new(("chat-preset", i))
                .small()
                .outline()
                .label(chat_preset_label(name))
                .selected(*feed == feed.with_preset(preset))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.set_chat_preset(preset, window, cx)));
            div().debug_selector(move || format!("chat-preset-{name}")).child(button)
        });
        let editor = cx.entity().downgrade();
        let fonts = CountdownFont::ALL.map(|v| (v.label().into(), v)).to_vec();
        let font = dropdown("chat-font", fonts, feed.font, false, move |font, _, cx| {
            editor.update(cx, |this, cx| this.update_chat(|feed| feed.font = font, cx)).ok();
        });
        let name_rgb = feed.name_rgb;
        vec![
            row(
                tr("Mostrar", "Show"),
                v_flex()
                    .gap_1()
                    .child(
                        TabBar::new("chat-platforms")
                            .segmented()
                            .small()
                            .selected_index(ChatPlatforms::ALL.iter().position(|p| *p == feed.platforms).unwrap_or(0))
                            .children(ChatPlatforms::ALL.map(|p| Tab::new().label(p.label())))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                let platforms = ChatPlatforms::ALL[*ix];
                                this.update_chat(|feed| feed.platforms = platforms, cx);
                            })),
                    )
                    .when(!connected, |el| el.child(hint(tr("Conecta Twitch o YouTube en Ajustes → Emisión.", "Connect Twitch or YouTube in Settings → Stream."), app))),
                app,
            ),
            row(tr("Estilo", "Style"), h_flex().debug_selector(|| "chat-presets".into()).gap_1().children(presets), app),
            row(
                tr("Letra", "Font"),
                h_flex().gap_2().child(font).child(div().w(px(110.)).flex_none().child(Input::new(&f.size).suffix(hint("px", app)))),
                app,
            ),
            color_row(tr("Texto", "Text"), &f.rgb, app),
            row(
                tr("Nombres", "Names"),
                v_flex()
                    .gap_2()
                    .child(
                        flag("chat-author-colors", name_rgb.is_none(), cx, |this, on, _, cx| {
                            let color = this.chat.as_ref().and_then(|f| parse_hex_color(&f.name_rgb.read(cx).value()));
                            let name_rgb = (!on).then(|| color.unwrap_or(0xFFFFFF));
                            this.update_chat(|feed| feed.name_rgb = name_rgb, cx);
                        })
                        .label(tr("El color de cada autor", "Each author's color")),
                    )
                    .when(name_rgb.is_some(), |el| el.child(color_input(&f.name_rgb, app))),
                app,
            ),
            row(
                tr("Fondo", "Background"),
                v_flex()
                    .gap_2()
                    .child(
                        TabBar::new("chat-background")
                            .segmented()
                            .small()
                            .selected_index(ChatBackground::ALL.iter().position(|b| *b == feed.background).unwrap_or(0))
                            .children(ChatBackground::ALL.map(|b| Tab::new().label(b.label())))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                let background = ChatBackground::ALL[*ix];
                                this.update_chat(|feed| feed.background = background, cx);
                            })),
                    )
                    .when(feed.background != ChatBackground::None, |el| {
                        el.child(color_input(&f.bg_rgb, app))
                            .child(percent_slider(&f.bg_opacity, feed.bg_opacity))
                            .child(Input::new(&f.bg_radius).prefix(hint(tr("Radio", "Radius"), app)).suffix(hint("px", app)))
                    }),
                app,
            ),
            row(tr("Separación", "Spacing"), div().w(px(110.)).child(Input::new(&f.gap).suffix(hint("px", app))), app),
            row(
                tr("Detalles", "Details"),
                h_flex()
                    .gap_4()
                    .child(
                        flag("chat-logos", feed.logos, cx, |this, on, _, cx| this.update_chat(|feed| feed.logos = on, cx))
                            .label(tr("Logo de la plataforma", "Platform logo")),
                    )
                    .child(
                        flag("chat-shadow", feed.shadow, cx, |this, on, _, cx| this.update_chat(|feed| feed.shadow = on, cx))
                            .label(tr("Sombra del texto", "Text shadow")),
                    ),
                app,
            ),
        ]
    }

    fn browser_rows(&self, browser: &BrowserSource, cx: &Context<Self>) -> Vec<Div> {
        let Some(fields) = &self.browser else { return Vec::new() };
        let app: &App = cx;
        let id = self.source_id;
        let editor = cx.entity().downgrade();
        let current = browser.fps;
        let fps = Button::new("browser-fps")
            .outline()
            .small()
            .label(format!("{current} fps"))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for fps in BROWSER_FPS {
                    let editor = editor.clone();
                    menu = menu.item(PopupMenuItem::new(format!("{fps} fps")).checked(fps == current).on_click(
                        move |_, _, cx| {
                            editor.update(cx, |this, cx| this.set_browser_fps(fps, cx)).ok();
                        },
                    ));
                }
                menu
            });
        let reload = Button::new("browser-reload").small().outline().label(tr("Recargar", "Reload")).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.main.update(cx, |m, _| m.reload_source(id)).ok();
            },
        ));
        vec![
            row("URL", h_flex().gap_2().child(div().flex_1().child(Input::new(&fields.url))).child(reload), app),
            row(
                tr("Página", "Page"),
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Input::new(&fields.size[0]).prefix(div().text_xs().child(tr("An", "W"))))
                            .child(Input::new(&fields.size[1]).prefix(div().text_xs().child(tr("Al", "H"))))
                            .child(fps),
                    )
                    .child(
                        flag("browser-adaptive", browser.adaptive_fps, cx, |this, on, _, cx| {
                            this.change(cx, |source| {
                                let SourceKind::Browser(b) = &mut source.kind else { return false };
                                b.adaptive_fps = on;
                                true
                            })
                        })
                        .label(tr("Reducir FPS si no hay cambios", "Reduce FPS when idle")),
                    )
                    .child(hint(
                        tr(
                            "Sólo se carga mientras la fuente se ve y sólo se captura si hay preview o emisión. Intro aplica los cambios.",
                            "Only loaded while the source is visible, and only captured when there is a preview or stream. Enter applies changes.",
                        ),
                        app,
                    )),
                app,
            ),
            row("CSS", Input::new(&fields.css), app),
        ]
        .into_iter()
        // En macOS la página aún no suena en el directo.
        .chain(cfg!(target_os = "linux").then(|| {
            row(
                tr("Sonido", "Sound"),
                h_flex()
                    .gap_4()
                    .child(div().flex_1().child(percent_slider(&fields.volume, browser.volume.min(100) as f32 / 100.)))
                    .child(
                        flag("browser-mute", browser.muted, cx, |this, on, _, cx| {
                            this.change(cx, |source| {
                                let SourceKind::Browser(b) = &mut source.kind else { return false };
                                b.muted = on;
                                true
                            })
                        })
                        .label(tr("Silenciar", "Mute")),
                    ),
                app,
            )
        }))
        .collect()
    }

    fn effect_rows(&self, kind: &SourceKind, fx: &Effects, cx: &Context<Self>) -> Vec<Div> {
        let Some(fields) = &self.effects else { return Vec::new() };
        let app: &App = cx;
        let editor = cx.entity().downgrade();
        let masks = Mask::ALL.map(|v| (v.label().into(), v)).to_vec();
        let shape = dropdown("fx-mask", masks, fx.mask, false, move |mask, _, cx| {
            editor.update(cx, |this, cx| this.update_effects(|fx| fx.mask = mask, cx)).ok();
        });
        let mut rows = vec![
            row(
                tr("Forma", "Shape"),
                h_flex().gap_2().child(shape).when(fx.mask == Mask::Rounded, |el| {
                    el.child(div().w(px(110.)).child(Input::new(&fields.radius).prefix(div().text_xs().child(tr("Radio", "Radius")))))
                }),
                app,
            ),
            row(
                tr("Borde", "Border"),
                h_flex()
                    .gap_2()
                    .child(div().w(px(110.)).child(Input::new(&fields.border_width).prefix(div().text_xs().child("Px"))))
                    .child(div().flex_1().child(color_input(&fields.border_color, app)))
                    .when(cfg!(target_os = "linux"), |el| {
                        el.child(
                            flag("fx-border-turn", fx.border_animated, cx, |this, on, _, cx| {
                                this.update_effects(|fx| fx.border_animated = on, cx)
                            })
                            .label(tr("Con luz que gira", "With a turning light")),
                        )
                    }),
                app,
            ),
            row(
                tr("Sombra", "Shadow"),
                flag("fx-shadow", fx.shadow, cx, |this, on, _, cx| this.update_effects(|fx| fx.shadow = on, cx))
                    .label(tr("Sombra suave debajo", "Soft shadow underneath")),
                app,
            ),
        ];
        #[cfg(target_os = "linux")]
        rows.extend(self.linux_effect_rows(kind, fx, cx));
        if !cfg!(target_os = "linux") && kind.supports_background_removal() {
            rows.push(row(
                tr("Fondo", "Background"),
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_4()
                            .child(
                                flag("fx-remove-bg", fx.remove_background, cx, |this, on, _, cx| {
                                    this.update_effects(|fx| fx.remove_background = on, cx)
                                })
                                .label(tr("Quitar el fondo (sin croma)", "Remove background (no chroma key)")),
                            )
                            // En Linux el recorte ya es ligero: no hay modo rápido.
                            .when(!cfg!(target_os = "linux"), |row| row.child(
                                flag("fx-fast-cutout", fx.fast_cutout, cx, |this, on, _, cx| {
                                    this.update_effects(|fx| fx.fast_cutout = on, cx)
                                })
                                .label(tr("Recorte rápido", "Fast cutout"))
                                .disabled(!fx.remove_background),
                            )),
                    )
                    .child(hint(if cfg!(target_os = "linux") {
                        tr(
                            "Un modelo de IA recorta a la persona en cada fotograma, en el propio ordenador. Funciona mejor con buena luz y un fondo que no se parezca a tu ropa.",
                            "An AI model cuts out the person on every frame, on this computer. Works best with good light and a background unlike your clothes.",
                        )
                    } else {
                        tr(
                            "Vision recorta a la persona en el Neural Engine. El recorte rápido gasta la mitad de CPU con bordes algo peores.",
                            "Vision cuts out the person on the Neural Engine. Fast cutout uses half the CPU, with slightly rougher edges.",
                        )
                    }, app)),
                app,
            ));
        }
        rows
    }

    /// Imagen, aspecto y fondo: lo que sólo sabe hacer el compositor de Linux.
    #[cfg(target_os = "linux")]
    fn linux_effect_rows(&self, kind: &SourceKind, fx: &Effects, cx: &Context<Self>) -> Vec<Div> {
        let Some(fields) = &self.effects else { return Vec::new() };
        let app: &App = cx;
        let editor = cx.entity().downgrade();
        let mut rows = Vec::new();
        if kind.supports_background_removal() {
            #[derive(Clone, Copy, PartialEq)]
            enum Background {
                Keep,
                Blur,
                Remove,
            }
            let current = match () {
                _ if fx.blur_background => Background::Blur,
                _ if fx.remove_background => Background::Remove,
                _ => Background::Keep,
            };
            let options = vec![
                (tr("Tal cual", "As is").into(), Background::Keep),
                (tr("Desenfocar", "Blur").into(), Background::Blur),
                (tr("Quitar (sin croma)", "Remove (no chroma key)").into(), Background::Remove),
            ];
            let editor = editor.clone();
            let menu = dropdown("fx-background", options, current, false, move |value, _, cx| {
                editor
                    .update(cx, |this, cx| {
                        this.update_effects(
                            |fx| (fx.blur_background, fx.remove_background) = (value == Background::Blur, value == Background::Remove),
                            cx,
                        )
                    })
                    .ok();
            });
            rows.push(row(
                tr("Fondo", "Background"),
                v_flex()
                    .gap_1()
                    .child(h_flex().gap_4().child(menu).when(current == Background::Blur, |el| {
                        el.child(div().flex_1().child(percent_slider(&fields.blur, fx.blur)))
                    }))
                    .when(current != Background::Keep, |el| {
                        el.child(hint(
                            tr(
                                "Un modelo de IA te separa del fondo en tu propio ordenador. Va mejor con buena luz y un fondo que no se parezca a tu ropa.",
                                "An AI model separates you from the background, on this computer. Works best with good light and a background unlike your clothes.",
                            ),
                            app,
                        ))
                    }),
                app,
            ));
        }
        rows.push(row(
            tr("Croma", "Chroma key"),
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            flag("fx-chroma", fx.chroma, cx, |this, on, _, cx| this.update_effects(|fx| fx.chroma = on, cx))
                                .label(tr("Quitar un color", "Remove a colour")),
                        )
                        .when(fx.chroma, |el| el.child(div().flex_1().child(color_input(&fields.chroma_color, app)))),
                )
                .when(fx.chroma, |el| {
                    el.child(
                        h_flex()
                            .gap_3()
                            .child(div().w(px(90.)).flex_none().text_xs().text_color(app.theme().muted_foreground).child(tr("Tolerancia", "Tolerance")))
                            .child(div().flex_1().child(percent_slider(&fields.extra[2], fx.chroma_tolerance))),
                    )
                    .child(hint(
                        tr(
                            "Para una tela verde o azul detrás de ti. Sube la tolerancia hasta que desaparezca; si te come a ti, bájala.",
                            "For a green or blue cloth behind you. Raise the tolerance until it's gone; lower it if it eats into you.",
                        ),
                        app,
                    ))
                }),
            app,
        ));
        let touched = [fx.brightness, fx.contrast, fx.saturation, fx.temperature, fx.sharpen, fx.vignette].iter().any(|v| *v != 0.);
        let labels = [
            (tr("Brillo", "Brightness"), fx.brightness),
            (tr("Contraste", "Contrast"), fx.contrast),
            (tr("Saturación", "Saturation"), fx.saturation),
            (tr("Temperatura", "Temperature"), fx.temperature),
        ];
        rows.push(row(
            tr("Imagen", "Picture"),
            v_flex()
                .gap_1p5()
                .children(labels.into_iter().zip(&fields.adjust).map(|((label, value), state)| {
                    h_flex()
                        .gap_3()
                        .child(div().w(px(90.)).flex_none().text_xs().text_color(app.theme().muted_foreground).child(label))
                        .child(div().flex_1().child(Slider::new(state)))
                        .child(div().w(px(40.)).flex_none().text_xs().child(format!("{:+.0}", value * 100.).replace("+0", "0")))
                }))
                .children([(tr("Nitidez", "Sharpness"), fx.sharpen, 0), (tr("Viñeta", "Vignette"), fx.vignette, 1)].map(
                    |(label, value, ix)| {
                        h_flex()
                            .gap_3()
                            .child(div().w(px(90.)).flex_none().text_xs().text_color(app.theme().muted_foreground).child(label))
                            .child(div().flex_1().child(Slider::new(&fields.extra[ix])))
                            .child(div().w(px(40.)).flex_none().text_xs().child(format!("{:.0}", value * 100.)))
                    },
                ))
                .child(
                    h_flex()
                        .gap_4()
                        .child(
                            flag("fx-mirror", fx.mirror, cx, |this, on, _, cx| this.update_effects(|fx| fx.mirror = on, cx))
                                .label(tr("Espejo", "Mirror")),
                        )
                        .child(div().flex_1())
                        .when(touched, |el| {
                            el.child(
                                Button::new("fx-reset")
                                    .ghost()
                                    .xsmall()
                                    .label(tr("Restablecer", "Reset"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        let sliders = this
                                            .effects
                                            .as_ref()
                                            .map(|f| f.adjust.iter().chain(&f.extra[..2]).cloned().collect::<Vec<_>>());
                                        for slider in sliders.into_iter().flatten() {
                                            slider.update(cx, |state, cx| state.set_value(0., window, cx));
                                        }
                                        this.apply(window, cx);
                                    })),
                            )
                        }),
                ),
            app,
        ));
        let looks = Look::ALL.map(|v| (v.label().into(), v)).to_vec();
        rows.push(row(
            tr("Filtro", "Filter"),
            h_flex().child(dropdown("fx-look", looks, fx.look, false, move |look, _, cx| {
                editor.update(cx, |this, cx| this.update_effects(|fx| fx.look = look, cx)).ok();
            })),
            app,
        ));
        rows
    }

    fn update_replay(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut ReplaySource)) {
        self.change(cx, |source| {
            let SourceKind::Replay(replay) = &mut source.kind else { return false };
            edit(replay);
            true
        });
    }

    fn replay_rows(&self, replay: &ReplaySource, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows = Vec::new();
        rows.push(row(
                tr("Duración", "Length"),
                TabBar::new("replay-secs")
                    .segmented()
                    .small()
                    .selected_index(ReplaySource::SECS.iter().position(|v| *v == replay.secs).unwrap_or(1))
                    .children(ReplaySource::SECS.map(|v| Tab::new().label(format!("{v} s"))))
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        let value = ReplaySource::SECS[*ix];
                        this.update_replay(cx, |r| r.secs = value);
                    })),
                cx,
            ));
            rows.push(row(
                tr("Velocidad", "Speed"),
                TabBar::new("replay-speed")
                    .segmented()
                    .small()
                    .selected_index(ReplaySource::SPEEDS.iter().position(|v| *v == replay.speed).unwrap_or(1))
                    .children(ReplaySource::SPEEDS.map(|v| Tab::new().label(format!("{v} %"))))
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        let value = ReplaySource::SPEEDS[*ix];
                        this.update_replay(cx, |r| r.speed = value);
                    })),
                cx,
            ));
        rows.push(row(
            tr("Clip", "Clip"),
            flag("replay-save", replay.save, cx, |this, on, _, cx| this.update_replay(cx, |r| r.save = on))
                .label(tr("Guardarlo en la carpeta de grabaciones", "Save it to the recordings folder")),
            cx,
        ));
        rows.push(hint(
            tr(
                "Sale al pulsar el botón de rebobinar, junto al de grabar (o Ctrl+Alt+R), mientras emites o grabas. Va sin sonido.",
                "Shows when you press the rewind button next to the record one (or Ctrl+Alt+R), while streaming or recording. It has no sound.",
            ),
            cx,
        ));
        rows
    }

    /// Cambia el bucle o el silencio de un vídeo (no reinicia la reproducción).
    fn update_video(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut bool, &mut bool)) {
        self.change(cx, |source| {
            let SourceKind::Video { looping, muted, .. } = &mut source.kind else { return false };
            edit(looping, muted);
            true
        });
    }

    /// Cambia la pantalla capturada. Si la fuente se llamaba como la pantalla
    /// anterior, pasa a llamarse como la nueva.
    fn set_screen(&mut self, screen_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let screens = self.screens.clone().unwrap_or_default();
        let title_of = |id: u32| screens.iter().find(|s| s.id == id).map(|s| s.title.clone());
        let id = self.source_id;
        let renamed = self
            .main
            .update(cx, |m, cx| {
                let source = m.source_mut(id)?;
                let SourceKind::Display { display_id, uuid, .. } = &mut source.kind else { return None };
                let chosen = screens.iter().find(|s| s.id == screen_id).and_then(|s| s.uuid.clone());
                if *display_id == screen_id && *uuid == chosen {
                    return None;
                }
                let previous = screens.iter().find(|s| s.is(*display_id, uuid.as_deref())).map(|s| s.title.clone());
                *display_id = screen_id;
                *uuid = chosen;
                let renamed = title_of(screen_id).filter(|_| previous.as_deref() == Some(source.name.as_str()));
                if let Some(name) = &renamed {
                    source.name = name.clone();
                }
                m.scene_changed(cx);
                renamed
            })
            .ok()
            .flatten();
        if let Some(name) = renamed {
            self.name.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        cx.notify();
    }

    fn set_cursor(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change(cx, |source| {
            let SourceKind::Display { show_cursor, .. } = &mut source.kind else { return false };
            *show_cursor = on;
            true
        });
    }

    fn load_cameras(cx: &mut Context<Self>) -> Task<()> {
        let load = cx.background_spawn(async { devices::list_cameras() });
        cx.spawn(async move |this, cx| {
            let cameras = load.await;
            this.update(cx, |this, cx| {
                this.cameras = Some(cameras.into());
                cx.notify();
            }).ok();
        })
    }

    /// Lee los formatos de la cámara `device_id` mientras el editor siga abierto:
    /// el activo cambia cuando el motor la abre (o la reabre) y la configura.
    fn load_camera_modes(device_id: String, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let id = device_id.clone();
                let modes = cx.background_spawn(async move { devices::camera_modes(&id) }).await;
                let alive = this.update(cx, |this, cx| {
                    let fresh = Some((device_id.clone(), modes));
                    if this.camera_modes != fresh {
                        this.camera_modes = fresh;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(CAMERA_MODES_REFRESH).await;
            }
        })
    }

    /// Resoluciones y fps que ofrece la cámara, con el formato en uso resaltado.
    fn camera_modes_row(&self, device_id: &str, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let modes = self.camera_modes.as_ref().filter(|(id, _)| id == device_id).map(|(_, modes)| modes);
        let body = match modes {
            None => hint(tr("Leyendo formatos…", "Reading formats…"), cx),
            Some(modes) if modes.modes.is_empty() => hint(
                tr("Sin formatos: el dispositivo no está conectado.", "No formats: the device isn't connected."),
                cx,
            ),
            Some(modes) => {
                let active = modes.active;
                let lines = modes.modes.iter().enumerate().map(|(i, mode)| {
                    let rates = mode.rates.iter().map(|r| devices::format_fps_range(*r)).collect::<Vec<_>>().join(" · ");
                    let in_use = active.filter(|(w, h, _)| (*w, *h) == (mode.width, mode.height));
                    let color = if in_use.is_some() { theme.foreground } else { theme.muted_foreground };
                    let suffix = in_use.map(|(_, _, fps)| match fps {
                        Some(fps) => format!("{} {} fps", tr("en uso a", "in use at"), devices::format_fps(fps)),
                        None => tr("en uso", "in use").to_string(),
                    });
                    h_flex()
                        .id(("camera-mode", i))
                        .gap_2()
                        .text_xs()
                        .text_color(color)
                        .child(div().w(px(76.)).flex_none().child(format!("{}×{}", mode.width, mode.height)))
                        .child(div().child(format!("{rates} fps")))
                        .child(div().text_color(theme.muted_foreground).child(mode.pixel_formats.join(", ")))
                        .when_some(suffix, |el, suffix| el.child(div().font_weight(FontWeight::SEMIBOLD).child(suffix)))
                });
                v_flex().gap_0p5().debug_selector(|| "camera-modes".into()).children(lines)
            }
        };
        row(tr("Formatos", "Formats"), body, cx)
    }

    fn set_camera(&mut self, id: &str, cx: &mut Context<Self>) {
        self.change(cx, |source| match &mut source.kind {
            SourceKind::Camera { device_id } if device_id != id => {
                id.clone_into(device_id);
                true
            }
            _ => false,
        });
    }

    fn camera_row(&self, device_id: &str, cx: &Context<Self>) -> Div {
        let default = tr("Predeterminado del sistema", "System default");
        let cameras = self.cameras.as_deref().unwrap_or_default();
        let label = if self.cameras.is_none() {
            tr("Buscando dispositivos…", "Looking for devices…")
        } else if device_id.is_empty() {
            default
        } else {
            cameras
                .iter()
                .find(|d| d.id == device_id)
                .map(|d| d.name.as_str())
                .unwrap_or(tr("Dispositivo desconectado", "Device disconnected"))
        };
        let devices = self.cameras.clone();
        let current = device_id.to_owned();
        let editor = cx.entity().downgrade();
        let picker = Button::new("camera-picker")
            .outline()
            .small()
            .label(label.to_owned())
            .dropdown_caret(true)
            .disabled(self.cameras.is_none())
            .dropdown_menu(move |mut menu, _, _| {
                let cameras = devices.as_deref().unwrap_or_default();
                let options = std::iter::once(("", default)).chain(cameras.iter().map(|d| (d.id.as_str(), d.name.as_str())));
                for (id, name) in options {
                    let (editor, id) = (editor.clone(), id.to_owned());
                    menu = menu.item(PopupMenuItem::new(name.to_owned()).checked(id == current).on_click(move |_, _, cx| {
                        editor.update(cx, |this, cx| this.set_camera(&id, cx)).ok();
                    }));
                }
                let editor = editor.clone();
                menu.separator().item(PopupMenuItem::new(tr("Actualizar dispositivos", "Refresh devices")).on_click(move |_, _, cx| {
                    editor.update(cx, |this, cx| {
                        this.cameras = None;
                        this.cameras_task = Some(Self::load_cameras(cx));
                        cx.notify();
                    }).ok();
                }))
            });
        row(tr("Dispositivo de vídeo", "Video device"), v_flex().gap_1()
            .child(h_flex().debug_selector(|| "camera-picker".into()).child(picker))
            .when(self.cameras.is_some() && cameras.is_empty(), |el| {
                el.child(hint(tr("No se detectan cámaras ni capturadoras.", "No cameras or capture cards detected."), cx))
            }), cx)
    }

    /// Selector de pantalla y cursor de una captura de pantalla.
    fn screen_row(&self, display_id: u32, uuid: Option<&str>, cursor: bool, cx: &Context<Self>) -> Div {
        let app: &App = cx;
        let current = self.screens.as_ref().map(|screens| screens.iter().find(|s| s.is(display_id, uuid)));
        let current_id = current.flatten().map(|s| s.id);
        let (label, detail): (String, Option<String>) = match current {
            None => (tr("Buscando pantallas…", "Looking for screens…").into(), None),
            Some(Some(screen)) => (screen.title.clone(), Some(screen.detail.clone())),
            Some(None) => (
                tr("Pantalla no conectada", "Screen not connected").into(),
                Some(
                    tr(
                        "No se captura otra en su lugar: aparece en cuanto vuelva.",
                        "No other screen is captured instead: it shows up as soon as it's back.",
                    )
                    .into(),
                ),
            ),
        };
        let options = self.screens.clone().unwrap_or_default();
        let editor = cx.entity().downgrade();
        let picker = Button::new("screen-picker")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(options.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for screen in &options {
                    let (editor, screen_id) = (editor.clone(), screen.id);
                    let item = PopupMenuItem::new(format!("{} · {}", screen.title, screen.detail))
                        .checked(Some(screen.id) == current_id)
                        .on_click(move |_, window, cx| {
                            editor.update(cx, |this, cx| this.set_screen(screen_id, window, cx)).ok();
                        });
                    menu = menu.item(item);
                }
                menu
            });
        let cursor =
            flag("screen-cursor", cursor, cx, |this, on, _, cx| this.set_cursor(on, cx)).label(tr("Mostrar cursor", "Show cursor"));
        row(
            "Monitor",
            v_flex()
                .gap_1()
                .child(h_flex().gap_4().child(picker).child(cursor))
                .when_some(detail, |el, detail| el.child(hint(detail, app))),
            app,
        )
    }

    /// Quita el recorte y refleja la nueva geometría en todos los campos.
    fn reset_crop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.source_id;
        self.main.update(cx, |m, cx| m.set_crop(id, Crop::default(), cx)).ok();
        for state in self.crop.iter().flatten() {
            state.update(cx, |s, cx| s.set_value("0", window, cx));
        }
        self.reload_rect(window, cx);
    }

    /// Tras «ajustar» o «centrar», refleja en los campos la geometría resultante.
    fn reload_rect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(main) = self.main.upgrade() else { return };
        let Some(source) = main.read(cx).source(self.source_id) else { return };
        for (state, value) in self.rect.iter().zip([source.x, source.y, source.w, source.h]) {
            state.update(cx, |s, cx| s.set_value(format!("{value:.0}"), window, cx));
        }
    }

    /// Cambios de la cuenta atrás que no pasan por un campo de texto (botones, menús).
    fn update_countdown(&mut self, edit: impl FnOnce(&mut Countdown), window: &mut Window, cx: &mut Context<Self>) {
        let id = self.source_id;
        let resized = self.main.update(cx, |m, cx| m.edit_countdown(id, edit, cx)).unwrap_or(false);
        if resized {
            self.reload_rect(window, cx);
        }
        cx.notify();
    }

    fn set_duration(&mut self, secs: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(fields) = &self.countdown {
            for (state, value) in fields.duration.iter().zip([secs / 3600, (secs / 60) % 60, secs % 60]) {
                state.update(cx, |s, cx| s.set_value(value.to_string(), window, cx));
            }
        }
        self.update_countdown(move |c| c.duration_secs = secs, window, cx);
    }

    fn countdown_rows(&self, c: &Countdown, cx: &Context<Self>) -> Vec<Div> {
        let (Some(f), Some(size), Some(color)) = (&self.countdown, &self.font_size, &self.color) else {
            return Vec::new();
        };
        let app: &App = cx;
        let editor = cx.entity().downgrade();
        let now = now_ms();
        // Las demás escenas, para «Y después».
        let other_scenes: Vec<(SharedString, Option<u64>)> = self
            .main
            .upgrade()
            .map(|main| {
                let config = &main.read(cx).config;
                let scenes = config.scenes.iter().filter(|s| s.id != config.active_scene);
                scenes.map(|s| (trf!("Pasar a «{}»", "Switch to “{}”", s.name).into(), Some(s.id))).collect()
            })
            .unwrap_or_default();
        let known_scenes: Vec<u64> = other_scenes.iter().filter_map(|(_, id)| *id).collect();
        let clock = c.clock_text(now);
        let (status, toggle_label, toggle_icon) = match c.state {
            CountdownState::Stopped => (trf!("Parada · {clock}", "Stopped · {clock}"), tr("Iniciar", "Start"), AppIcon::Play),
            _ if c.is_finished(now) => (tr("Terminada", "Finished").to_string(), tr("Volver a empezar", "Start over"), AppIcon::Play),
            CountdownState::Running { .. } => (trf!("En marcha · {clock}", "Running · {clock}"), tr("Pausar", "Pause"), AppIcon::Pause),
            CountdownState::Paused { .. } => (trf!("En pausa · {clock}", "Paused · {clock}"), tr("Reanudar", "Resume"), AppIcon::Play),
        };
        let stopped = c.state == CountdownState::Stopped;
        let presets = [1u64, 5, 10, 15, 30].map(|min| {
            Button::new(("countdown-preset", min as usize)).xsmall().ghost().label(format!("{min} min")).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.set_duration(min * 60, window, cx)),
            )
        });
        let style = &c.style;
        vec![
            row(
                tr("Duración", "Duration"),
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Input::new(&f.duration[0]).suffix(hint("h", app)))
                            .child(Input::new(&f.duration[1]).suffix(hint("min", app)))
                            .child(Input::new(&f.duration[2]).suffix(hint("s", app))),
                    )
                    .child(h_flex().gap_1().children(presets))
                    .when(!stopped, |el| {
                        el.child(hint(tr("La nueva duración se aplica al reiniciar.", "The new duration applies on reset."), app))
                    }),
                app,
            ),
            row(
                "Control",
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("countdown-toggle").small().primary().icon(toggle_icon.icon()).label(toggle_label).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                let now = now_ms();
                                this.update_countdown(move |c| c.toggle(now), window, cx);
                            }),
                        ),
                    )
                    .child(
                        Button::new("countdown-reset")
                            .small()
                            .outline()
                            .icon(AppIcon::RotateCcw.icon())
                            .label(tr("Reiniciar", "Reset"))
                            .disabled(stopped)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.update_countdown(Countdown::reset, window, cx)
                            })),
                    )
                    .child(div().flex_1().text_sm().text_right().child(status)),
                app,
            ),
            row(
                tr("Al mostrar", "When shown"),
                v_flex()
                    .gap_2()
                    .child(
                        flag("countdown-auto-start", c.auto_start, cx, |this, on, window, cx| {
                            this.update_countdown(move |c| c.auto_start = on, window, cx)
                        })
                        .label(tr("Iniciar automáticamente al mostrar", "Start automatically when shown")),
                    )
                    .child(
                        flag("countdown-auto-reset", c.auto_reset, cx, |this, on, window, cx| {
                            this.update_countdown(move |c| c.auto_reset = on, window, cx)
                        })
                        .label(tr("Reiniciar automáticamente al mostrar", "Reset automatically when shown")),
                    ),
                app,
            ),
            row(tr("Texto antes", "Text before"), Input::new(&f.prefix), app),
            row(tr("Al terminar", "When finished"), Input::new(&f.end_text), app),
            row(
                tr("Y después", "And then"),
                countdown_picker(
                    "countdown-then",
                    editor.clone(),
                    std::iter::once((tr("Seguir en esta escena", "Stay on this scene").into(), None)).chain(other_scenes).collect(),
                    // Una escena borrada cuenta como ninguna.
                    c.then_scene.filter(|id| known_scenes.contains(id)),
                    |c, v| c.then_scene = v,
                ),
                app,
            ),
            row(
                tr("Formato", "Format"),
                countdown_picker(
                    "countdown-format",
                    editor.clone(),
                    CountdownFormat::ALL.map(|v| (v.label().into(), v)).to_vec(),
                    style.format,
                    |c, v| c.style.format = v,
                ),
                app,
            ),
            row(
                tr("Letra", "Font"),
                h_flex()
                    .gap_2()
                    .child(countdown_picker(
                        "countdown-font",
                        editor.clone(),
                        CountdownFont::ALL.map(|v| (v.label().into(), v)).to_vec(),
                        style.font,
                        |c, v| c.style.font = v,
                    ))
                    .child(countdown_picker(
                        "countdown-weight",
                        editor,
                        CountdownWeight::ALL.map(|v| (v.label().into(), v)).to_vec(),
                        style.weight,
                        |c, v| c.style.weight = v,
                    ))
                    .child(div().w(px(110.)).flex_none().child(Input::new(size).suffix(hint("px", app)))),
                app,
            ),
            color_row("Color", color, app),
            row(
                tr("Fondo", "Background"),
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(flag("countdown-bg", style.background, cx, |this, on, window, cx| {
                                this.update_countdown(move |c| c.style.background = on, window, cx)
                            }))
                            .child(hint(
                                if style.background {
                                    tr("Caja redondeada detrás del texto", "Rounded box behind the text")
                                } else {
                                    tr("Sin fondo", "No background")
                                },
                                app,
                            )),
                    )
                    .when(style.background, |el| {
                        el.child(color_input(&f.bg_color, app))
                            .child(percent_slider(&f.bg_opacity, style.bg_opacity))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(Input::new(&f.bg_radius).prefix(hint(tr("Radio", "Radius"), app)).suffix(hint("px", app)))
                                    .child(Input::new(&f.bg_padding).prefix(hint(tr("Margen", "Padding"), app)).suffix(hint("px", app))),
                            )
                    }),
                app,
            ),
        ]
    }
}

/// Desplegable para elegir un valor de estilo de la cuenta atrás.
fn countdown_picker<T: Copy + PartialEq + 'static>(
    id: &'static str,
    editor: WeakEntity<SourceEditor>,
    options: Vec<(SharedString, T)>,
    current: T,
    set: fn(&mut Countdown, T),
) -> AnyElement {
    dropdown(id, options, current, false, move |value, window, cx| {
        editor.update(cx, |this, cx| this.update_countdown(|c| set(c, value), window, cx)).ok();
    })
}

/// Deslizador de 0 a 1 con su valor en porcentaje al lado.
fn percent_slider(state: &Entity<SliderState>, value: f32) -> Div {
    h_flex()
        .gap_3()
        .child(div().flex_1().child(Slider::new(state)))
        .child(div().w(px(40.)).text_xs().child(trf!("{:.0} %", "{:.0}%", value * 100.)))
}

/// Interruptor pequeño del editor; `set` recibe el valor nuevo. La etiqueta,
/// si lleva, la pone quien lo usa.
fn flag(
    id: &'static str,
    checked: bool,
    cx: &Context<SourceEditor>,
    set: impl Fn(&mut SourceEditor, bool, &mut Window, &mut Context<SourceEditor>) + 'static,
) -> Switch {
    Switch::new(id).small().checked(checked).on_change(cx.listener(move |this, on: &bool, window, cx| set(this, *on, window, cx)))
}

/// Nombre visible de un estilo de `ChatFeed::PRESETS` (el original, en
/// español, sigue sirviendo de identificador).
fn chat_preset_label(name: &'static str) -> &'static str {
    match name {
        "Burbujas" => tr("Burbujas", "Bubbles"),
        "Transparente" => tr("Transparente", "Transparent"),
        "Claro" => tr("Claro", "Light"),
        other => other,
    }
}

/// Muestra del color + campo hexadecimal (avisa si no es válido).
fn color_input(state: &Entity<InputState>, cx: &App) -> Div {
    let valid = parse_hex_color(&state.read(cx).value());
    let swatch: Option<Hsla> = valid.map(|v| rgb(v).into());
    let theme = cx.theme();
    h_flex()
        .gap_2()
        .child(
            div()
                .size(px(28.))
                .flex_none()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .when_some(swatch, |el, c| el.bg(c)),
        )
        .child(Input::new(state))
        .when(valid.is_none(), |el| el.child(div().text_xs().text_color(palette::warn()).child(tr("Usa #RRGGBB", "Use #RRGGBB"))))
}

/// Cada cuánto se releen los formatos de la cámara con su editor abierto.
const CAMERA_MODES_REFRESH: Duration = Duration::from_secs(2);

/// Texto de ayuda o unidad, pequeño y atenuado.
fn hint(text: impl IntoElement, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text)
}

fn color_row(label: &'static str, state: &Entity<InputState>, cx: &App) -> Div {
    row(label, color_input(state, cx), cx)
}

fn row(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .child(div().w(px(96.)).flex_none().text_sm().text_color(cx.theme().muted_foreground).child(label))
        .child(div().flex_1().min_w_0().child(control))
}

impl Render for SourceEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.opacity.read(cx).value().start();
        let id = self.source_id;
        // Una sola copia de la fuente por render (la ventana puede rehacer este
        // diálogo con cada frame del preview).
        let main = self.main.upgrade();
        let current = main.as_ref().and_then(|main| main.read(cx).source(id));
        // Tamaño original y recorte actual, para orientar al usuario.
        let native = main.as_ref().and_then(|main| main.read(cx).engine.native_size(id));
        let crop = current.as_ref().map(|s| s.crop).unwrap_or_default();
        let cropped = !crop.is_empty();
        let crop_hint = match native {
            Some(n) => {
                let (vw, vh) = crop.visible(n);
                format!("Original {:.0}×{:.0} · visible {vw:.0}×{vh:.0}", n.0, n.1)
            }
            None => tr("Esperando la primera imagen de la fuente…", "Waiting for the source's first frame…").to_string(),
        };
        let kind = current.as_ref().map(|s| &s.kind);
        // La cuenta atrás tiene su propia sección (incluye tamaño y color de letra).
        let countdown = match kind {
            Some(SourceKind::Countdown(c)) if self.countdown.is_some() => Some(c),
            _ => None,
        };
        let is_countdown = countdown.is_some();
        let video = match kind {
            Some(SourceKind::Video { looping, muted, .. }) => Some((*looping, *muted)),
            _ => None,
        };
        let countdown_rows = countdown.map(|c| self.countdown_rows(c, cx)).unwrap_or_default();
        let chat_rows = match kind {
            Some(SourceKind::ChatFeed(feed)) => self.chat_rows(feed, cx),
            _ => Vec::new(),
        };
        let browser_rows = match kind {
            Some(SourceKind::Browser(b)) => self.browser_rows(b, cx),
            _ => Vec::new(),
        };
        let alert_rows = match kind {
            Some(SourceKind::TwitchAlerts(style)) => self.alert_rows(style, cx),
            _ => Vec::new(),
        };
        let replay_rows = match kind {
            Some(SourceKind::Replay(replay)) => self.replay_rows(replay, cx),
            _ => Vec::new(),
        };
        let visualizer = match kind {
            Some(SourceKind::Visualizer(v)) => Some(v.style),
            _ => None,
        };
        let style_row = visualizer.map(|style| {
            row(
                tr("Estilo", "Style"),
                TabBar::new("visualizer-style")
                    .segmented()
                    .small()
                    .selected_index(VisualizerStyle::ALL.iter().position(|s| *s == style).unwrap_or(0))
                    .children(VisualizerStyle::ALL.map(|s| Tab::new().label(s.label())))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        let style = VisualizerStyle::ALL[*ix];
                        this.change(cx, |source| {
                            let SourceKind::Visualizer(v) = &mut source.kind else { return false };
                            v.style = style;
                            true
                        });
                    })),
                cx,
            )
        });
        // Sin nada sonando en la mezcla, las barras no se mueven.
        let no_audio = visualizer.is_some()
            && main.as_ref().is_some_and(|main| {
                let audio = &main.read(cx).config.audio;
                !audio.system_enabled && !audio.mic_enabled
            });
        let effect_rows = current.as_ref().map(|s| self.effect_rows(&s.kind, &s.effects, cx)).unwrap_or_default();
        // Formatos de la cámara elegida: se vuelven a leer si cambia (también al deshacer).
        if let Some(SourceKind::Camera { device_id }) = kind
            && self.camera_modes_for.as_deref() != Some(device_id.as_str())
        {
            self.camera_modes_for = Some(device_id.clone());
            self._camera_modes_task = Some(Self::load_camera_modes(device_id.clone(), cx));
        }
        let modes_row = match kind {
            Some(SourceKind::Camera { device_id }) => Some(self.camera_modes_row(device_id, cx)),
            _ => None,
        };
        let device_row = match kind {
            Some(SourceKind::Camera { device_id }) => Some(self.camera_row(device_id, cx)),
            Some(SourceKind::Display { display_id, show_cursor, uuid }) => {
                Some(self.screen_row(*display_id, uuid.as_deref(), *show_cursor, cx))
            }
            _ => None,
        };
        let app: &App = cx;
        v_flex()
            .gap_3()
            .child(row(tr("Nombre", "Name"), Input::new(&self.name), app))
            .children(device_row)
            .children(modes_row)
            .children(matches!(kind, Some(SourceKind::NowPlaying(_))).then(|| {
                row(
                    "",
                    hint(
                        tr(
                            "Enseña la canción de Spotify, el navegador o cualquier reproductor del equipo, y se esconde cuando no suena nada. Sin directo ni grabación se ve una de ejemplo.",
                            "Shows the song from Spotify, the browser or any player on this computer, and hides when nothing plays. A sample shows while not streaming or recording.",
                        ),
                        app,
                    ),
                    app,
                )
            }))
            .children(
                match kind {
                    Some(SourceKind::Weather(_)) => Some(tr(
                        "Escribe tu ciudad o pueblo. La temperatura y el cielo vienen de Open-Meteo, sin cuenta, y se renuevan cada 10 minutos.",
                        "Type your city or town. Temperature and sky come from Open-Meteo, no account needed, and refresh every 10 minutes.",
                    )),
                    Some(SourceKind::LastFollower(_)) => Some(tr(
                        "Enseña el último seguidor de tu canal de Twitch conectado. Sin ninguno todavía, se ve un nombre de ejemplo hasta que emites.",
                        "Shows the latest follower of your connected Twitch channel. With none yet, a sample name shows until you go live.",
                    )),
                    Some(SourceKind::LastSubscriber(_)) => Some(tr(
                        "Enseña la última suscripción que llega con Joelive abierto y la recuerda. Sin ninguna todavía, se ve un nombre de ejemplo hasta que emites.",
                        "Shows the latest subscription that arrives while Joelive is open, and remembers it. With none yet, a sample name shows until you go live.",
                    )),
                    _ => None,
                }
                .map(|text| row("", hint(text, app), app)),
            )
            .children(countdown_rows)
            .children(chat_rows)
            .children(alert_rows)
            .children(style_row)
            .children(replay_rows)
            .when_some(self.bars.as_ref(), |el, bars| {
                let range = format!("{}–{}", Visualizer::BARS.start(), Visualizer::BARS.end());
                el.child(row(tr("Barras", "Bars"), div().w(px(110.)).child(Input::new(bars).suffix(hint(range, app))), app))
            })
            .when_some(self.text.as_ref(), |el, text| {
                let label = match kind {
                    Some(SourceKind::Weather(_)) => tr("Lugar", "Place"),
                    _ if self.subtitle.is_some() => tr("Título", "Title"),
                    _ => tr("Texto", "Text"),
                };
                el.child(row(label, Input::new(text), app))
            })
            .when_some(self.subtitle.as_ref(), |el, text| el.child(row(tr("Subtítulo", "Subtitle"), Input::new(text), app)))
            .when(!is_countdown, |el| {
                el.when_some(self.font_size.as_ref(), |el, size| el.child(row(tr("Tamaño (px)", "Size (px)"), Input::new(size), app)))
                    .when_some(self.color.as_ref(), |el, color| {
                        let label = match (&self.subtitle, &self.end_color) {
                            (Some(_), _) => tr("Color de la barra", "Bar color"),
                            (_, Some(_)) => tr("Graves", "Bass"),
                            _ => "Color",
                        };
                        el.child(color_row(label, color, app))
                    })
                    .when_some(self.end_color.as_ref(), |el, color| el.child(color_row(tr("Agudos", "Treble"), color, app)))
                    .when(no_audio, |el| {
                        el.child(hint(
                            tr(
                                "Se mueve con lo que suena en el directo: activa el audio del sistema o el micrófono en el mezclador.",
                                "It follows what's playing on the stream: turn on system audio or the microphone in the mixer.",
                            ),
                            app,
                        ))
                    })
            })
            .when_some(self.path.as_ref(), |el, path| el.child(row(tr("Archivo", "File"), Input::new(path), app)))
            .children(browser_rows)
            .when_some(video, |el, (looping, muted)| {
                el.child(row(
                    tr("Reproducción", "Playback"),
                    h_flex()
                        .gap_4()
                        .child(
                            flag("video-loop", looping, cx, |this, on, _, cx| this.update_video(cx, |looping, _| *looping = on))
                                .label(tr("Repetir en bucle", "Loop")),
                        )
                        .child(
                            flag("video-mute", muted, cx, |this, on, _, cx| this.update_video(cx, |_, muted| *muted = on))
                                .label(tr("Silenciar audio", "Mute audio")),
                        ),
                    app,
                ))
            })
            .child(row(
                tr("Posición", "Position"),
                h_flex().gap_2().child(Input::new(&self.rect[0]).prefix(div().text_xs().child("X"))).child(
                    Input::new(&self.rect[1]).prefix(div().text_xs().child("Y")),
                ),
                app,
            ))
            .child(row(
                tr("Tamaño", "Size"),
                h_flex().gap_2().child(Input::new(&self.rect[2]).prefix(div().text_xs().child(tr("An", "W")))).child(
                    Input::new(&self.rect[3]).prefix(div().text_xs().child(tr("Al", "H"))),
                ),
                app,
            ))
            .when_some(self.crop.as_ref(), |el, [left, top, right, bottom]| {
                el.child(row(
                    tr("Recorte (px)", "Crop (px)"),
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Input::new(left).prefix(div().text_xs().child(tr("Izq", "L"))))
                                .child(Input::new(top).prefix(div().text_xs().child(tr("Arr", "T"))))
                                .child(Input::new(right).prefix(div().text_xs().child(tr("Der", "R"))))
                                .child(Input::new(bottom).prefix(div().text_xs().child(tr("Abj", "B")))),
                        )
                        .child(hint(crop_hint, app))
                        .child(hint(
                            tr(
                                if cfg!(target_os = "macos") { "En el preview: arrastra los tiradores laterales, o ⌥ + esquina." } else { "En el preview: arrastra los tiradores laterales, o Alt + esquina." },
                                if cfg!(target_os = "macos") { "In the preview: drag the side handles, or ⌥ + corner." } else { "In the preview: drag the side handles, or Alt + corner." },
                            ),
                            app,
                        )),
                    app,
                ))
            })
            .child(row(
                tr("Opacidad", "Opacity"),
                percent_slider(&self.opacity, opacity),
                app,
            ))
            .children(effect_rows)
            .child(row(
                tr("Ajuste", "Arrange"),
                h_flex()
                    .gap_2()
                    .child(Button::new("fit").small().outline().label(tr("Ajustar al lienzo", "Fit to canvas")).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.main.update(cx, |m, cx| m.fit_to_canvas(id, cx)).ok();
                            this.reload_rect(window, cx);
                        },
                    )))
                    .child(Button::new("center").small().outline().label(tr("Centrar", "Center")).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.main.update(cx, |m, cx| m.center_source(id, cx)).ok();
                            this.reload_rect(window, cx);
                        },
                    )))
                    .when(is_countdown, |el| {
                        el.child(
                            Button::new("actual-size")
                                .small()
                                .outline()
                                .label(tr("Tamaño real", "Actual size"))
                                .tooltip(tr("Caja al tamaño de la letra (1:1), sin escalar", "Box at the font size (1:1), unscaled"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.main.update(cx, |m, cx| m.countdown_actual_size(id, cx)).ok();
                                    this.reload_rect(window, cx);
                                })),
                        )
                    })
                    .when(self.crop.is_some(), |el| {
                        el.child(
                            Button::new("reset-crop")
                                .small()
                                .outline()
                                .label(tr("Quitar recorte", "Remove crop"))
                                .disabled(!cropped)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.reset_crop(window, cx))),
                        )
                    }),
                app,
            ))
    }
}

pub fn edit_source(m: &mut MainView, id: u64, window: &mut Window, cx: &mut Context<MainView>) {
    let main = cx.entity().downgrade();
    let Some(source) = m.source(id) else { return };
    // Sin repetirse cuando la fuente se llama como su tipo.
    let kind = source.kind.type_label();
    let title = if source.name == kind { source.name.clone() } else { format!("{kind} · {}", source.name) };
    let on_the_right = source.x + source.w / 2. > m.canvas().0 as f32 / 2.;
    let entity = cx.new(|cx| SourceEditor::new(m, id, source, main, window, cx));
    // Cacheado: la capa de diálogos se rehace con cada frame del preview.
    let body = cx.new(|_| super::measured::Measured::new(entity));
    window.open_dialog(cx, move |dialog, window, cx| {
        const WIDTH: f32 = 520.;
        // A un lado del preview y sin oscurecerlo, para ver los cambios mientras se
        // hacen: al contrario de donde está la fuente.
        let aside = ((f32::from(super::main_view::content_size(window).width) - WIDTH) / 2. - 16.).max(0.);
        dialog
            .title(title.clone())
            .w(px(WIDTH))
            .overlay(false)
            .left(px(if on_the_right { -aside } else { aside }))
            // El hueco es para la barra de desplazamiento, que flota encima.
            .child(div().max_h(px(560.)).pr(px(14.)).overflow_y_scrollbar().child(super::measured::Measured::element(&body, cx)))
            .footer(DialogFooter::new().child(DialogClose::new().trigger(|b: Button| b.primary().label(tr("Hecho", "Done")))))
    });
}

#[cfg(test)]
mod tests {
    use super::{DisplayInfo, HashMap, label_screens};

    fn display(id: u32, width: u32, height: u32) -> DisplayInfo {
        DisplayInfo { id, uuid: String::new(), width, height }
    }

    #[test]
    fn screens_take_macos_names_and_number_duplicates() {
        let displays = [display(34, 1024, 600), display(4, 1920, 1080), display(5, 1920, 1080), display(9, 800, 600)];
        let names = HashMap::from([(34, "Elgato Prompter".to_string()), (4, "DELL P2419H".into()), (5, "DELL P2419H".into())]);
        let screens = label_screens(&displays, &names, 4);
        let titles: Vec<&str> = screens.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Elgato Prompter", "DELL P2419H (1)", "DELL P2419H (2)", "Pantalla 4"]);
        assert_eq!(screens[1].detail, "1920×1080 puntos · principal");
        assert_eq!(screens[0].detail, "1024×600 puntos");
    }
}
