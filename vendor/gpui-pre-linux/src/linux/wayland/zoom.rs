//! Joelive: zoom de la interfaz en Wayland.
//!
//! GPUI usa como píxeles lógicos los de la superficie de Wayland. Con zoom `z`,
//! un píxel lógico ocupa `z` de la superficie: lo que llega del compositor
//! (tamaños, posición del puntero, desplazamiento) se divide por `z`, lo que se
//! le manda (geometría, tamaño mínimo, viewport, regiones, menú, IME) se
//! multiplica, y la escala de dibujo es la del monitor por `z`, así que todo se
//! ve más grande y nítido. Necesita escala fraccionaria y viewport: sin ellos
//! el zoom queda en 1.

use std::sync::atomic::{AtomicU32, Ordering};

/// 0: todavía sin leer.
static ZOOM: AtomicU32 = AtomicU32::new(0);

/// Fija el zoom (de 0,5 a 3) antes de abrir ventanas. `JOELIVE_UI_SCALE`,
/// si está puesta, tiene preferencia.
pub fn set(z: f32) {
    if std::env::var_os("JOELIVE_UI_SCALE").is_none() && z.is_finite() {
        ZOOM.store(z.clamp(0.5, 3.0).to_bits(), Ordering::Relaxed);
    }
}

/// El zoom (`JOELIVE_UI_SCALE` o el de `set`, de 0,5 a 3; 1 si no se indica).
pub(crate) fn zoom() -> f32 {
    let bits = ZOOM.load(Ordering::Relaxed);
    if bits != 0 {
        return f32::from_bits(bits);
    }
    let z = std::env::var("JOELIVE_UI_SCALE")
        .ok()
        .and_then(|v| v.trim().replace(',', ".").parse::<f32>().ok())
        .filter(|z| z.is_finite())
        .map_or(1.0, |z| z.clamp(0.5, 3.0));
    ZOOM.store(z.to_bits(), Ordering::Relaxed);
    z
}

/// Sin escala fraccionaria ni viewport no se puede hacer: zoom 1.
pub(crate) fn disable() {
    ZOOM.store(1.0f32.to_bits(), Ordering::Relaxed);
}

/// Píxeles de superficie (Wayland) a lógicos (GPUI).
pub(crate) fn to_logical(v: f32) -> f32 {
    v / zoom()
}

/// Píxeles lógicos (GPUI) a enteros de superficie (Wayland).
pub(crate) fn to_surface(v: f32) -> i32 {
    (v * zoom()).round() as i32
}
