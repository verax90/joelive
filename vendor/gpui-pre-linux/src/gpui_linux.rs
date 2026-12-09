#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};
// Joelive: zoom de la interfaz en Wayland.
#[cfg(feature = "wayland")]
pub use linux::set_ui_zoom;
