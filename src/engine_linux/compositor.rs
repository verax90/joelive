//! Composición de los lienzos. En Linux irá con wgpu/Vulkan (fase 4).

use crate::config::Countdown;

/// Tamaño en píxeles de una imagen. Pendiente de decodificar imágenes en Linux.
pub fn image_size(_path: &str) -> Option<(f32, f32)> {
    None
}

/// Tamaño de la tarjeta más grande de una cuenta atrás. Pendiente del texto en Linux.
pub fn countdown_size(_countdown: &Countdown) -> Option<(f32, f32)> {
    None
}
