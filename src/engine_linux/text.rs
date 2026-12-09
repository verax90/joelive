//! Texto rasterizado con cosmic-text, para el compositor y para medir cajas
//! desde la UI. Sale en RGBA premultiplicado, a su tamaño natural.

use crate::config::{CountdownFont, CountdownStyle, CountdownWeight};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use parking_lot::Mutex;
use std::sync::LazyLock;

/// Cargar las fuentes del sistema cuesta: una sola vez para toda la app.
static FONTS: LazyLock<Mutex<(FontSystem, SwashCache)>> =
    LazyLock::new(|| Mutex::new((FontSystem::new(), SwashCache::new())));

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub rgb: u32,
    pub font: CountdownFont,
    pub weight: CountdownWeight,
}

impl TextStyle {
    /// La de las fuentes de texto: negrita del sistema.
    pub fn bold(size: f32, rgb: u32) -> Self {
        Self { size, rgb, font: CountdownFont::System, weight: CountdownWeight::Bold }
    }
}

/// Imagen RGBA premultiplicada.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn layout(fonts: &mut FontSystem, text: &str, style: &TextStyle) -> (Buffer, u32, u32) {
    let size = style.size.clamp(4.0, 2000.0);
    let line = (size * 1.25).ceil();
    let mut buffer = Buffer::new(fonts, Metrics::new(size, line));
    buffer.set_size(None, None);
    let family = match style.font {
        CountdownFont::System | CountdownFont::Rounded => Family::SansSerif,
        CountdownFont::Serif => Family::Serif,
        CountdownFont::Mono => Family::Monospace,
    };
    let weight = match style.weight {
        CountdownWeight::Regular => Weight::NORMAL,
        CountdownWeight::Semibold => Weight::SEMIBOLD,
        CountdownWeight::Bold => Weight::BOLD,
        CountdownWeight::Black => Weight::BLACK,
    };
    buffer.set_text(text, &Attrs::new().family(family).weight(weight), Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);
    let (mut w, mut lines) = (0.0f32, 0usize);
    for run in buffer.layout_runs() {
        w = w.max(run.line_w);
        lines += 1;
    }
    (buffer, w.ceil() as u32, (lines as f32 * line).ceil() as u32)
}

/// Tamaño del texto en píxeles.
pub fn measure(text: &str, style: &TextStyle) -> (u32, u32) {
    let mut guard = FONTS.lock();
    let (_, w, h) = layout(&mut guard.0, text, style);
    (w, h)
}

/// El texto pintado en una imagen de su tamaño. `None` si queda vacío.
pub fn rasterize(text: &str, style: &TextStyle) -> Option<Bitmap> {
    let mut guard = FONTS.lock();
    let (fonts, cache) = &mut *guard;
    let (mut buffer, w, h) = layout(fonts, text, style);
    if w == 0 || h == 0 {
        return None;
    }
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let rgb = style.rgb;
    let base = Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    buffer.draw(fonts, cache, base, |x, y, gw, gh, color| {
        let a = u16::from(color.a());
        if a == 0 {
            return;
        }
        for py in y.max(0)..(y + gh as i32).min(h as i32) {
            for px in x.max(0)..(x + gw as i32).min(w as i32) {
                let at = ((py as u32 * w + px as u32) * 4) as usize;
                // Glifos que se solapan: se queda la cobertura mayor.
                if u16::from(rgba[at + 3]) >= a {
                    continue;
                }
                rgba[at] = ((u16::from(color.r()) * a + 127) / 255) as u8;
                rgba[at + 1] = ((u16::from(color.g()) * a + 127) / 255) as u8;
                rgba[at + 2] = ((u16::from(color.b()) * a + 127) / 255) as u8;
                rgba[at + 3] = a as u8;
            }
        }
    });
    Some(Bitmap { width: w, height: h, rgba })
}

fn countdown_text_style(style: &CountdownStyle) -> TextStyle {
    TextStyle { size: style.size, rgb: style.rgb, font: style.font, weight: style.weight }
}

fn padding(style: &CountdownStyle) -> u32 {
    if style.background { style.bg_padding.clamp(0.0, 1000.0).round() as u32 } else { 0 }
}

/// Tamaño de la tarjeta de una cuenta atrás con este texto (con su fondo).
pub fn countdown_card_size(text: &str, style: &CountdownStyle) -> Option<(u32, u32)> {
    let (w, h) = measure(text, &countdown_text_style(style));
    let pad = padding(style);
    (w > 0 && h > 0).then_some((w + pad * 2, h + pad * 2))
}

/// La tarjeta de una cuenta atrás: caja redondeada (si la lleva) y el texto encima.
pub fn countdown_card(text: &str, style: &CountdownStyle) -> Option<Bitmap> {
    let glyphs = rasterize(text, &countdown_text_style(style))?;
    if !style.background {
        return Some(glyphs);
    }
    let pad = padding(style);
    let (w, h) = (glyphs.width + pad * 2, glyphs.height + pad * 2);
    let radius = style.bg_radius.max(0.0).min(w.min(h) as f32 / 2.0);
    let opacity = style.bg_opacity.clamp(0.0, 1.0);
    let bg = style.bg_rgb;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            // Cobertura de la caja redondeada en este píxel (borde suavizado).
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dx = (radius - cx).max(cx - (w as f32 - radius)).max(0.0);
            let dy = (radius - cy).max(cy - (h as f32 - radius)).max(0.0);
            let coverage = if radius > 0.0 { (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0) } else { 1.0 };
            let a = coverage * opacity;
            let at = ((y * w + x) * 4) as usize;
            let c = |shift: u32| (((bg >> shift) & 0xFF) as f32 * a).round() as u8;
            rgba[at..at + 4].copy_from_slice(&[c(16), c(8), c(0), (a * 255.0).round() as u8]);
        }
    }
    // El texto encima («source over» premultiplicado).
    for y in 0..glyphs.height {
        for x in 0..glyphs.width {
            let src = ((y * glyphs.width + x) * 4) as usize;
            let a = u32::from(glyphs.rgba[src + 3]);
            if a == 0 {
                continue;
            }
            let dst = (((y + pad) * w + x + pad) * 4) as usize;
            for c in 0..4 {
                let under = u32::from(rgba[dst + c]);
                rgba[dst + c] = (u32::from(glyphs.rgba[src + c]) + (under * (255 - a) + 127) / 255).min(255) as u8;
            }
        }
    }
    Some(Bitmap { width: w, height: h, rgba })
}
