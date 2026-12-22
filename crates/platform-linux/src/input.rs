//! Botones extra del ratón como atajos globales.
//!
//! En Wayland no hay forma general de escuchar el ratón fuera de la ventana
//! (en macOS es un CGEventTap). De momento el gancho no recibe nada.

pub struct MouseButtonHook;

impl MouseButtonHook {
    pub fn start(_on_press: impl Fn(i64) + Send + 'static) -> Self {
        log::info!("Botones del ratón como atajos: todavía no disponible en Linux");
        Self
    }

    pub fn set_buttons(&self, _buttons: impl IntoIterator<Item = i64>) {}

    pub fn set_learning(&self, _on: bool) {}
}

pub fn has_permission() -> bool {
    true
}

/// En macOS, el panel de Accesibilidad; en Linux no hay permiso que pedir.
pub const PERMISSION_SETTINGS_URL: &str = "";

pub fn request_permission() {}
