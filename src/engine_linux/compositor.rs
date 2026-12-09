//! Composición de los lienzos en Linux.
//!
//! Compositor provisional en la CPU, en BGRA: colores y pantalla (fases 2 y 3).
//! El definitivo irá en la GPU con wgpu/Vulkan (fase 4) y pintará todo lo demás.

use super::capture::Frame;
use crate::config::{Canvas, Countdown, Layout, Scene, SourceKind};

/// Tamaño en píxeles de una imagen (sólo lee la cabecera).
pub fn image_size(path: &str) -> Option<(f32, f32)> {
    image::image_dimensions(path).ok().map(|(w, h)| (w as f32, h as f32))
}

/// Tamaño de la caja de una cuenta atrás: el de su texto más ancho (duración
/// completa o texto final), en píxeles de lienzo.
pub fn countdown_size(countdown: &Countdown) -> Option<(f32, f32)> {
    countdown
        .layout_texts()
        .iter()
        .filter_map(|text| super::text::countdown_card_size(text, &countdown.style))
        .map(|(w, h)| (w as f32, h as f32))
        .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
}

/// Rectángulo de una fuente recortado al lienzo, en píxeles enteros.
fn clip(layout: &Layout, w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let x0 = layout.x.max(0.0).round() as usize;
    let y0 = layout.y.max(0.0).round() as usize;
    let x1 = ((layout.x + layout.w).round().max(0.0) as usize).min(w);
    let y1 = ((layout.y + layout.h).round().max(0.0) as usize).min(h);
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

/// Pinta `src` estirado al rectángulo de `layout` (vecino más próximo). Si
/// ocupa justo su tamaño, copia filas enteras.
fn blit(frame: &mut [u8], w: usize, h: usize, layout: &Layout, src: &Frame) {
    let Some((x0, y0, x1, y1)) = clip(layout, w, h) else { return };
    let (lw, lh) = (layout.w.max(1.0), layout.h.max(1.0));
    let exact = lw.round() as usize == src.width && lh.round() as usize == src.height;
    for y in y0..y1 {
        let sy = (((y as f32 - layout.y + 0.5) / lh * src.height as f32) as usize).min(src.height - 1);
        let src_row = &src.bgra[sy * src.width * 4..(sy + 1) * src.width * 4];
        let dst_row = &mut frame[(y * w + x0) * 4..(y * w + x1) * 4];
        if exact {
            let sx0 = (x0 as f32 - layout.x).round().max(0.0) as usize;
            let n = (x1 - x0).min(src.width.saturating_sub(sx0));
            dst_row[..n * 4].copy_from_slice(&src_row[sx0 * 4..(sx0 + n) * 4]);
            continue;
        }
        for (i, px) in dst_row.chunks_exact_mut(4).enumerate() {
            let x = x0 + i;
            let sx = (((x as f32 - layout.x + 0.5) / lw * src.width as f32) as usize).min(src.width - 1);
            px.copy_from_slice(&src_row[sx * 4..sx * 4 + 4]);
            px[3] = 255;
        }
    }
}

/// Compone la escena en un lienzo `width`×`height` BGRA sobre negro.
/// `screen` es el último fotograma de la captura de pantalla, si la hay.
pub fn compose_bgra(scene: &Scene, canvas: Canvas, width: u32, height: u32, screen: Option<&Frame>) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut frame = vec![0u8; w * h * 4];
    for px in frame.chunks_exact_mut(4) {
        px[3] = 255;
    }
    for source in &scene.sources {
        let layout = source.layout(canvas);
        if !layout.visible {
            continue;
        }
        if matches!(source.kind, SourceKind::Display { .. } | SourceKind::Window { .. }) {
            if let Some(screen) = screen {
                blit(&mut frame, w, h, &layout, screen);
            }
            continue;
        }
        let SourceKind::Color { rgb } = source.kind else { continue };
        let Some((x0, y0, x1, y1)) = clip(&layout, w, h) else { continue };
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
