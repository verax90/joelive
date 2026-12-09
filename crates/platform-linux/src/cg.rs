//! Pantallas conectadas.
//!
//! En Wayland una app no ve las pantallas: se elige qué capturar en el diálogo
//! del portal (xdg-desktop-portal). Hasta que llegue esa captura no hay ninguna.

pub fn active_displays() -> Vec<u32> {
    Vec::new()
}

pub fn display_uuid(_id: u32) -> String {
    String::new()
}
