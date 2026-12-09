//! Composición de los lienzos en Linux.
//!
//! Fase 2: compositor provisional en la CPU, en BGRA, que sólo pinta las fuentes
//! de color (lo justo para el selftest y para probar la emisión). El definitivo
//! irá en la GPU con wgpu/Vulkan (fase 4) y pintará todo lo demás.

use crate::config::{Canvas, Countdown, Scene, SourceKind};

/// Tamaño en píxeles de una imagen. Pendiente de decodificar imágenes en Linux.
pub fn image_size(_path: &str) -> Option<(f32, f32)> {
    None
}

/// Tamaño de la tarjeta más grande de una cuenta atrás. Pendiente del texto en Linux.
pub fn countdown_size(_countdown: &Countdown) -> Option<(f32, f32)> {
    None
}

/// Compone la escena en un lienzo `width`×`height` BGRA sobre negro.
pub fn compose_bgra(scene: &Scene, canvas: Canvas, width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut frame = vec![0u8; w * h * 4];
    for px in frame.chunks_exact_mut(4) {
        px[3] = 255;
    }
    for source in &scene.sources {
        let SourceKind::Color { rgb } = source.kind else { continue };
        let layout = source.layout(canvas);
        if !layout.visible {
            continue;
        }
        let x0 = layout.x.max(0.0).round() as usize;
        let y0 = layout.y.max(0.0).round() as usize;
        let x1 = ((layout.x + layout.w).round().max(0.0) as usize).min(w);
        let y1 = ((layout.y + layout.h).round().max(0.0) as usize).min(h);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let color = [(rgb & 0xFF) as u8, ((rgb >> 8) & 0xFF) as u8, ((rgb >> 16) & 0xFF) as u8];
        let alpha = source.opacity.clamp(0.0, 1.0);
        for y in y0..y1 {
            let row = &mut frame[(y * w + x0) * 4..(y * w + x1) * 4];
            if alpha >= 1.0 {
                for px in row.chunks_exact_mut(4) {
                    px[..3].copy_from_slice(&color);
                }
            } else {
                for px in row.chunks_exact_mut(4) {
                    for c in 0..3 {
                        px[c] = (px[c] as f32 * (1.0 - alpha) + color[c] as f32 * alpha).round() as u8;
                    }
                }
            }
        }
    }
    frame
}
