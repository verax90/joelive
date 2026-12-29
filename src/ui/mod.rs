//! Interfaz GPUI: arranque de la app, tema, recursos y utilidades compartidas.

mod about;
mod accounts;
mod clipboard;
mod dialogs;
#[cfg(target_os = "linux")]
mod favorites;
mod gpu;
mod history;
// Joelive: el preview de Linux se pinta como imagen (en macOS, como superficie).
#[cfg(target_os = "linux")]
mod linux_preview;
mod main_view;
mod measured;
mod meters;
mod settings;
mod chat;
mod live_panel;
mod twitch;
#[cfg(target_os = "linux")]
mod prompt;
#[cfg(target_os = "linux")]
mod profiles;
mod update;
mod youtube;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod ui_tests;

use crate::config::{Config, Platform};
use crate::i18n::tr;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use std::borrow::Cow;
use std::path::PathBuf;
use std::rc::Rc;

actions!(
    midulive,
    [
        Quit, ShowAbout, OpenSettings, ToggleStream, ToggleRecord, DeleteSelected, NudgeLeft, NudgeRight, NudgeUp, NudgeDown,
        Scene1, Scene2, Scene3, Scene4, Scene5, Scene6, Scene7, Scene8, Scene9, Undo, Redo, CopyItem, PasteItem,
        ToggleChatPanel, ChatZoomIn, ChatZoomOut, Sound1, Sound2, Sound3, Sound4, Sound5, Sound6, Sound7, Sound8, Sound9,
        StopSounds, PlayReplay, CheckForUpdates
    ]
);

/// Iconos propios (SVG estilo Lucide) que complementan el set incluido en gpui-kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIcon {
    Monitor,
    Window,
    Camera,
    Image,
    Type,
    Lock,
    Unlock,
    Volume,
    VolumeOff,
    MicOff,
    Radio,
    Record,
    Pencil,
    Layers,
    Timer,
    Play,
    Pause,
    RotateCcw,
    Film,
    MessageSquare,
    MessagesSquare,
    Send,
    LogIn,
    Wrench,
    BadgeCheck,
    MonitorUp,
    Blend,
    Smartphone,
    Megaphone,
    Gift,
    Users,
    Flame,
    Sparkles,
    Star,
}

impl AppIcon {
    fn path(self) -> &'static str {
        match self {
            AppIcon::Monitor => "midulive/monitor.svg",
            AppIcon::Window => "midulive/window.svg",
            AppIcon::Camera => "midulive/camera.svg",
            AppIcon::Image => "midulive/image.svg",
            AppIcon::Type => "midulive/type.svg",
            AppIcon::Lock => "midulive/lock.svg",
            AppIcon::Unlock => "midulive/unlock.svg",
            AppIcon::Volume => "midulive/volume.svg",
            AppIcon::VolumeOff => "midulive/volume-off.svg",
            AppIcon::MicOff => "midulive/mic-off.svg",
            AppIcon::Radio => "midulive/radio.svg",
            AppIcon::Record => "midulive/record.svg",
            AppIcon::Pencil => "midulive/pencil.svg",
            AppIcon::Layers => "midulive/layers.svg",
            AppIcon::Timer => "midulive/timer.svg",
            AppIcon::Play => "midulive/play.svg",
            AppIcon::Pause => "midulive/pause.svg",
            AppIcon::RotateCcw => "midulive/rotate-ccw.svg",
            AppIcon::Film => "midulive/film.svg",
            AppIcon::MessageSquare => "midulive/message-square.svg",
            AppIcon::MessagesSquare => "midulive/messages-square.svg",
            AppIcon::Send => "midulive/send.svg",
            AppIcon::LogIn => "midulive/log-in.svg",
            AppIcon::Wrench => "midulive/wrench.svg",
            AppIcon::BadgeCheck => "midulive/badge-check.svg",
            AppIcon::MonitorUp => "midulive/monitor-up.svg",
            AppIcon::Blend => "midulive/blend.svg",
            AppIcon::Smartphone => "midulive/smartphone.svg",
            AppIcon::Megaphone => "midulive/megaphone.svg",
            AppIcon::Gift => "midulive/gift.svg",
            AppIcon::Users => "midulive/users.svg",
            AppIcon::Flame => "midulive/flame.svg",
            AppIcon::Sparkles => "midulive/sparkles.svg",
            AppIcon::Star => "midulive/star.svg",
        }
    }

    pub fn icon(self) -> Icon {
        Icon::default().path(self.path())
    }
}

macro_rules! embedded_icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("midulive/", $name, ".svg"),
            include_bytes!(concat!("../../resources/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = embedded_icons![
    "monitor", "window", "camera", "image", "type", "lock", "unlock", "volume", "volume-off", "mic-off",
    "radio", "record", "pencil", "layers", "timer", "play", "pause", "rotate-ccw",
    "film", "message-square", "messages-square", "send", "log-in", "wrench", "badge-check", "monitor-up", "blend", "smartphone",
    "megaphone", "gift", "users", "flame", "sparkles", "star", "twitch",
];

/// Logos oficiales a color (Simple Icons, CC0). Se pintan con `img()`, que
/// respeta los colores del SVG; `svg()` sólo admite un color.
const PLATFORM_LOGOS: &[(&str, &[u8])] = &[
    ("midulive/platforms/youtube.svg", include_bytes!("../../resources/platforms/youtube.svg")),
    ("midulive/platforms/twitch.svg", include_bytes!("../../resources/platforms/twitch.svg")),
    ("midulive/platforms/kick.svg", include_bytes!("../../resources/platforms/kick.svg")),
    ("midulive/platforms/instagram.svg", include_bytes!("../../resources/platforms/instagram.svg")),
    ("midulive/platforms/tiktok.svg", include_bytes!("../../resources/platforms/tiktok.svg")),
    ("midulive/platforms/x.svg", include_bytes!("../../resources/platforms/x.svg")),
    ("midulive/platforms/facebook.svg", include_bytes!("../../resources/platforms/facebook.svg")),
    ("midulive/platforms/linkedin.svg", include_bytes!("../../resources/platforms/linkedin.svg")),
];

/// Morado de Twitch.
pub const TWITCH_PURPLE: u32 = 0x9146FF;

/// Icono de Lucide incluido en la app (`icons/<name>.svg`).
pub fn lucide(name: &'static str) -> Icon {
    Icon::default().path(SharedString::from(format!("icons/{name}.svg")))
}

/// Logo de Twitch de un solo color (el del texto), como los demás iconos: el
/// contorno con los ojos (el logo a color, como máscara, sale macizo).
pub fn twitch_glyph() -> Icon {
    Icon::default().path("midulive/twitch.svg")
}

/// Logo de la plataforma a 18 px. RTMP personalizado usa un icono genérico.
pub fn platform_logo(platform: Platform, muted: Hsla) -> AnyElement {
    platform_logo_sized(platform, 18., muted)
}

pub fn platform_logo_sized(platform: Platform, size: f32, muted: Hsla) -> AnyElement {
    let path = match platform {
        Platform::YouTube => "midulive/platforms/youtube.svg",
        Platform::Twitch => "midulive/platforms/twitch.svg",
        Platform::Kick => "midulive/platforms/kick.svg",
        Platform::Instagram => "midulive/platforms/instagram.svg",
        Platform::TikTok => "midulive/platforms/tiktok.svg",
        Platform::X => "midulive/platforms/x.svg",
        Platform::Facebook => "midulive/platforms/facebook.svg",
        Platform::LinkedIn => "midulive/platforms/linkedin.svg",
        Platform::Custom => {
            return div()
                .flex()
                .flex_none()
                .size(px(size))
                .items_center()
                .justify_center()
                .child(AppIcon::Radio.icon().small().text_color(muted))
                .into_any_element();
        }
    };
    img(path).flex_none().size(px(size)).into_any_element()
}

/// Recursos de gpui-kit más los iconos propios incrustados en el binario.
struct AppAssets;

/// Iconos de Lucide que usa la app y no vienen en el paquete por defecto de
/// gpui-kit (sin ellos, el botón sale vacío). Se sirven en su ruta de siempre.
macro_rules! lucide_icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../../resources/icons/lucide/", $name, ".svg")) as &[u8])),*]
    };
}

const LUCIDE_EXTRA: &[(&str, &[u8])] =
    lucide_icons!["audio-lines", "cloud-sun", "columns-3", "external-link", "globe", "id-card", "keyboard", "music", "panel-right", "pause", "play", "redo-2", "refresh-cw", "rewind", "search", "trash", "undo-2", "user-plus"];

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = ICONS.iter().chain(PLATFORM_LOGOS).chain(LUCIDE_EXTRA).find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// Colores propios que no forman parte del tema de componentes.
pub mod palette {
    use gpui_kit::{Hsla, rgb};

    pub fn live() -> Hsla {
        rgb(0xFF3B4E).into()
    }
    pub fn ok() -> Hsla {
        rgb(0x34D399).into()
    }
    pub fn warn() -> Hsla {
        rgb(0xFBBF24).into()
    }
    pub fn panel() -> Hsla {
        rgb(0x15171C).into()
    }
    #[allow(dead_code)]
    pub fn panel_header() -> Hsla {
        rgb(0x1A1D23).into()
    }
    pub fn row_hover() -> Hsla {
        rgb(0x1F232B).into()
    }
    pub fn row_selected() -> Hsla {
        rgb(0x2A2550).into()
    }
    pub fn stage() -> Hsla {
        rgb(0x08090B).into()
    }
    pub fn accent() -> Hsla {
        rgb(0x7C6CFF).into()
    }
}

static VEIL: std::sync::OnceLock<gpui::Hsla> = std::sync::OnceLock::new();
/// Diálogos abiertos que no oscurecen lo de detrás (el editor de una fuente).
static BARE_DIALOGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Mientras vive, el diálogo abierto no lleva velo.
pub struct BareDialog;

impl BareDialog {
    pub fn new() -> Self {
        BARE_DIALOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self
    }
}

impl Drop for BareDialog {
    fn drop(&mut self) {
        BARE_DIALOGS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// El color del velo de detrás de un diálogo, si toca pintarlo.
pub fn dialog_veil(window: &mut Window, cx: &mut App) -> Option<gpui::Hsla> {
    let bare = BARE_DIALOGS.load(std::sync::atomic::Ordering::Relaxed) > 0;
    use gpui_kit::component::WindowExt as _;
    (window.has_active_dialog(cx) && !bare).then(|| VEIL.get().copied()).flatten()
}

fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |t| {
        t.background = rgb(0x0E0F13).into();
        t.foreground = rgb(0xE6E8EE).into();
        t.border = rgb(0x24272F).into();
        t.input = rgb(0x2C303A).into();
        t.muted = rgb(0x1C1F26).into();
        t.muted_foreground = rgb(0x8B93A7).into();
        t.primary = palette::accent();
        t.primary_hover = rgb(0x8F81FF).into();
        t.primary_active = rgb(0x6A5AF0).into();
        t.primary_foreground = rgb(0xFFFFFF).into();
        t.ring = palette::accent();
        t.button_primary = palette::accent();
        t.button_primary_hover = rgb(0x8F81FF).into();
        t.button_primary_active = rgb(0x6A5AF0).into();
        t.button_primary_foreground = rgb(0xFFFFFF).into();
        t.button_danger = palette::live();
        t.button_danger_hover = rgb(0xFF5A6A).into();
        t.button_danger_active = rgb(0xE5303F).into();
        t.button_danger_foreground = rgb(0xFFFFFF).into();
        t.secondary = rgb(0x1F232B).into();
        t.secondary_hover = rgb(0x272C36).into();
        t.secondary_active = rgb(0x2E3440).into();
        t.popover = rgb(0x181B21).into();
        t.title_bar = rgb(0x111318).into();
        t.title_bar_border = rgb(0x24272F).into();
        t.danger = palette::live();
        t.danger_hover = rgb(0xFF5A6A).into();
        t.danger_active = rgb(0xE5303F).into();
        t.slider_bar = palette::accent();
        // El velo de los diálogos lo pinta la ventana (ver `dialog_veil`): el del kit
        // cubre también el margen de la sombra y se ve un rectángulo más grande que la app.
        VEIL.get_or_init(|| t.overlay);
        t.overlay = gpui::transparent_black();
        t.radius = px(6.);
        t.radius_lg = px(10.);
        t.font_size = px(13.);
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(shortcut!("q"), Quit, None),
        KeyBinding::new(shortcut!(","), OpenSettings, None),
        KeyBinding::new(shortcut!("shift-s"), ToggleStream, None),
        KeyBinding::new(shortcut!("shift-r"), ToggleRecord, None),
        KeyBinding::new(shortcut!("1"), Scene1, None),
        KeyBinding::new(shortcut!("2"), Scene2, None),
        KeyBinding::new(shortcut!("3"), Scene3, None),
        KeyBinding::new(shortcut!("4"), Scene4, None),
        KeyBinding::new(shortcut!("5"), Scene5, None),
        KeyBinding::new(shortcut!("6"), Scene6, None),
        KeyBinding::new(shortcut!("7"), Scene7, None),
        KeyBinding::new(shortcut!("8"), Scene8, None),
        KeyBinding::new(shortcut!("9"), Scene9, None),
        // En teclados donde «+» va con mayúsculas, ⌘= también agranda.
        KeyBinding::new(shortcut!("+"), ChatZoomIn, None),
        KeyBinding::new(shortcut!("="), ChatZoomIn, None),
        KeyBinding::new(shortcut!("-"), ChatZoomOut, None),
        // Botonera: los mismos atajos que crea «Atajos del sistema» en GNOME, que
        // además funcionan con la ventana en segundo plano.
        KeyBinding::new(shortcut!("alt-1"), Sound1, None),
        KeyBinding::new(shortcut!("alt-2"), Sound2, None),
        KeyBinding::new(shortcut!("alt-3"), Sound3, None),
        KeyBinding::new(shortcut!("alt-4"), Sound4, None),
        KeyBinding::new(shortcut!("alt-5"), Sound5, None),
        KeyBinding::new(shortcut!("alt-6"), Sound6, None),
        KeyBinding::new(shortcut!("alt-7"), Sound7, None),
        KeyBinding::new(shortcut!("alt-8"), Sound8, None),
        KeyBinding::new(shortcut!("alt-9"), Sound9, None),
        KeyBinding::new(shortcut!("alt-0"), StopSounds, None),
        #[cfg(target_os = "linux")]
        KeyBinding::new(shortcut!("alt-r"), PlayReplay, None),
        KeyBinding::new("backspace", DeleteSelected, Some("Joelive")),
        KeyBinding::new("delete", DeleteSelected, Some("Joelive")),
        KeyBinding::new("left", NudgeLeft, Some("Joelive")),
        KeyBinding::new("right", NudgeRight, Some("Joelive")),
        KeyBinding::new("up", NudgeUp, Some("Joelive")),
        KeyBinding::new("down", NudgeDown, Some("Joelive")),
        // En el contexto de la ventana principal: dentro de un campo de texto
        // ganan los atajos propios del campo (deshacer texto, copiar texto).
        KeyBinding::new(shortcut!("z"), Undo, Some("Joelive")),
        KeyBinding::new(shortcut!("shift-z"), Redo, Some("Joelive")),
        KeyBinding::new(shortcut!("y"), Redo, Some("Joelive")),
        KeyBinding::new(shortcut!("c"), CopyItem, Some("Joelive")),
        KeyBinding::new(shortcut!("v"), PasteItem, Some("Joelive")),
    ]);
}

/// Menús de la app, en el idioma actual (se rehacen al cambiarlo).
pub fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Joelive").items([
            MenuItem::action(tr("Acerca de Joelive", "About Joelive"), ShowAbout),
            MenuItem::action(tr("Buscar actualizaciones…", "Check for Updates…"), CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action(tr("Ajustes…", "Settings…"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(tr("Salir de Joelive", "Quit Joelive"), Quit),
        ]),
        Menu::new(tr("Edición", "Edit")).items([
            MenuItem::action(tr("Deshacer", "Undo"), Undo),
            MenuItem::action(tr("Rehacer", "Redo"), Redo),
            MenuItem::separator(),
            MenuItem::action(tr("Copiar escena o fuente", "Copy Scene or Source"), CopyItem),
            MenuItem::action(tr("Pegar", "Paste"), PasteItem),
        ]),
        Menu::new(tr("Emisión", "Stream")).items([
            MenuItem::action(tr("Iniciar / detener transmisión", "Start / Stop Streaming"), ToggleStream),
            MenuItem::action(tr("Iniciar / detener grabación", "Start / Stop Recording"), ToggleRecord),
            MenuItem::separator(),
            MenuItem::action(tr("Mostrar / ocultar panel de chat", "Show / Hide Chat Panel"), ToggleChatPanel),
        ]),
    ]);
}

/// Un atajo con la tecla de comandos de cada sistema: Cmd en Mac, Ctrl en
/// Linux. (El `secondary` de GPUI sólo vale en los keymaps que se leen de archivo.)
macro_rules! shortcut {
    ($keys:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $keys) } else { concat!("ctrl-", $keys) }
    };
}
pub(crate) use shortcut;

/// La tecla de comandos en los atajos: `cmd` en Mac, `ctrl` en Linux.
#[cfg(test)]
pub const MOD: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

/// El modificador de los atajos tal como se escribe en la ayuda de los botones:
/// ⌘ en Mac, «Ctrl+» en Linux.
pub const MOD_KEY: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };

/// Id de la app en Linux: el de su `.desktop` y su icono.
pub const APP_ID: &str = "dev.joedoe.joelive";

pub fn run() {
    // Joelive: zoom de la interfaz en Wayland (vendor/gpui-pre-linux), antes de
    // abrir la ventana. `JOELIVE_UI_SCALE`, si viene puesta, manda.
    #[cfg(target_os = "linux")]
    gpui_linux::set_ui_zoom(Config::load().ui.effective_scale());
    gpui_kit::application().with_assets(AppAssets).with_quit_mode(QuitMode::LastWindowClosed).run(
        |cx: &mut App| {
            gpui_kit::init(cx);
            apply_theme(cx);
            bind_keys(cx);
            #[cfg(target_os = "linux")]
            prompt::install(cx);
            // El idioma del sistema antes de cargar: una configuración nueva crea
            // su escena por defecto con el nombre en ese idioma.
            crate::i18n::apply(crate::i18n::Language::System);
            let config = Config::load();
            crate::i18n::apply(config.ui.language);
            set_menus(cx);
            let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
            let opened = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(1120.), px(640.))),
                    // En Linux, el escritorio asocia la ventana a su lanzador
                    // (dev.joedoe.joelive.desktop) por este id.
                    app_id: Some(APP_ID.into()),
                    titlebar: Some(TitlebarOptions {
                        // gpui-component coloca los semáforos para una barra de 34 px (y = 9);
                        // la nuestra es más alta, así que los bajamos para centrarlos.
                        traffic_light_position: Some(point(px(9.), px(9. + (main_view::TOP_HEIGHT - 34.) / 2.))),
                        ..TitleBar::title_bar_options()
                    }),
                    ..TitleBar::window_options()
                },
                cx,
                |window, cx| cx.new(|cx| main_view::Shell::new(config, window, cx)),
            );
            if let Err(error) = opened {
                eprintln!("{}", trf!("No se pudo abrir la ventana: {error:#}", "Could not open the window: {error:#}"));
                cx.quit();
                return;
            }
            cx.activate(true);
        },
    );
}

/// Cifras de ancho fijo (OpenType `tnum`): un contador que cambia no mueve lo
/// que tiene al lado.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// Texto que ocupa al menos el ancho de `template` (más si no cabe), para que
/// la barra de estado no baile cuando cambian las cifras. Con
/// [`tabular_figures`], basta con que la plantilla tenga tantos dígitos como el
/// valor más largo esperado.
pub fn steady(text: impl Into<SharedString>, template: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .whitespace_nowrap()
        // Sin alto ni pintura: sólo aporta su ancho.
        .child(div().h_0().overflow_hidden().child(template))
        .child(text.into())
}

/// Desplegable para elegir un valor de `options` (texto, valor), con `current`
/// marcado. Deshabilitado no abre menú.
pub fn dropdown<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    options: Vec<(SharedString, T)>,
    current: T,
    disabled: bool,
    on_pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label = options.iter().find(|(_, v)| *v == current).map(|(l, _)| l.clone()).unwrap_or_else(|| "—".into());
    let button = Button::new(id).outline().small().label(label).dropdown_caret(true);
    if disabled {
        return button.disabled(true).into_any_element();
    }
    // El menú se rehace cada vez que se abre: sus opciones comparten el callback.
    let on_pick = Rc::new(on_pick);
    button
        .dropdown_menu(move |mut menu, _, _| {
            for (label, value) in options.iter().cloned() {
                let on_pick = on_pick.clone();
                let checked = value == current;
                menu = menu.item(
                    PopupMenuItem::new(label).checked(checked).on_click(move |_, window, cx| on_pick(value.clone(), window, cx)),
                );
            }
            menu
        })
        .into_any_element()
}

/// Pide un archivo (o, con `directory`, una carpeta) con el diálogo de macOS.
/// `None` si se cancela.
pub fn pick_path(cx: &App, directory: bool, prompt: &'static str) -> impl Future<Output = Option<PathBuf>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: !directory,
        directories: directory,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    async move { paths.await.ok()?.ok()??.into_iter().next() }
}

/// "01:02:03"
pub fn format_clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= 1024.0 * MB { format!("{:.2} GB", b / (1024.0 * MB)) } else { format!("{:.1} MB", b / MB) }
}

pub use crate::config::parse_hex_color;

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn formats() {
        assert_eq!(format_clock(3723), "01:02:03");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }
}

#[cfg(test)]
mod asset_tests {
    use super::*;
    use core::prelude::v1::test;

    /// Cada icono de Lucide que pide el código está empaquetado: si no, el botón sale vacío.
    #[test]
    fn every_lucide_icon_used_is_bundled() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
        let mut missing = Vec::new();
        let mut files = vec![dir];
        while let Some(path) = files.pop() {
            if path.is_dir() {
                files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            let code = std::fs::read_to_string(&path).unwrap_or_default();
            for (at, _) in code.match_indices("lucide(\"") {
                let name: String = code[at + 8..].chars().take_while(|c| *c != '"').collect();
                let asset = format!("icons/{name}.svg");
                if !matches!(AppAssets.load(&asset), Ok(Some(_))) {
                    missing.push(asset);
                }
            }
        }
        assert!(missing.is_empty(), "iconos sin empaquetar: {missing:?}");
    }
}
