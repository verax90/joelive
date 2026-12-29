//! Texto rasterizado con cosmic-text, para el compositor y para medir cajas
//! desde la UI. Sale en RGBA premultiplicado, a su tamaño natural.

use crate::config::{CountdownFont, CountdownStyle, CountdownWeight};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use parking_lot::Mutex;
use std::sync::LazyLock;

/// Cargar las fuentes del sistema cuesta: una sola vez para toda la app.
static FONTS: LazyLock<Mutex<(FontSystem, SwashCache)>> = LazyLock::new(|| {
    let mut fonts = FontSystem::new();
    use_system_families(&mut fonts);
    Mutex::new((fonts, SwashCache::new()))
});

/// Las familias genéricas (sans, serif, mono) que tiene configuradas el
/// sistema. cosmic-text no lee fontconfig: sin esto, un peso que no tenga la
/// sans por defecto (p. ej. «medium» en Noto Sans) acaba en otra familia
/// cualquiera que sí lo tenga, incluso una monoespaciada.
fn use_system_families(fonts: &mut FontSystem) {
    let family = |generic: &str| -> Option<String> {
        let out = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", generic]).output().ok()?;
        let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
        (!name.is_empty()).then_some(name)
    };
    let db = fonts.db_mut();
    if let Some(name) = family("sans-serif") {
        db.set_sans_serif_family(name);
    }
    if let Some(name) = family("serif") {
        db.set_serif_family(name);
    }
    if let Some(name) = family("monospace") {
        db.set_monospace_family(name);
    }
}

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
    layout_with(fonts, text, style.size, family, weight)
}

fn layout_with(fonts: &mut FontSystem, text: &str, size: f32, family: Family<'_>, weight: Weight) -> (Buffer, u32, u32) {
    let size = size.clamp(4.0, 2000.0);
    let line = (size * 1.25).ceil();
    let mut buffer = Buffer::new(fonts, Metrics::new(size, line));
    buffer.set_size(None, None);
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
    let (buffer, w, h) = layout(fonts, text, style);
    draw_buffer(fonts, cache, buffer, w, h, style.rgb)
}

fn draw_buffer(fonts: &mut FontSystem, cache: &mut SwashCache, mut buffer: Buffer, w: u32, h: u32, rgb: u32) -> Option<Bitmap> {
    if w == 0 || h == 0 {
        return None;
    }
    let mut rgba = vec![0u8; (w * h * 4) as usize];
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

// ----- Tarjeta del chat («Chat individual») -----

/// Fondo de la tarjeta del chat (y color de la inicial del autor), como en Midulive.
const CHAT_BACKGROUND: u32 = 0x101116;
/// Radio de la tarjeta, en proporción al tamaño de letra.
pub const CHAT_RADIUS: f32 = 0.55;

impl Bitmap {
    fn new(width: u32, height: u32) -> Self {
        Self { width, height, rgba: vec![0; (width * height * 4) as usize] }
    }

    /// Pinta `src` encima en (x, y) («source over» premultiplicado), con
    /// `mask(x, y)` como cobertura extra (1 = entera).
    fn draw(&mut self, src: &Bitmap, x: i32, y: i32, mask: impl Fn(u32, u32) -> f32) {
        for sy in 0..src.height {
            let dy = y + sy as i32;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for sx in 0..src.width {
                let dx = x + sx as i32;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let m = mask(sx, sy);
                let s = ((sy * src.width + sx) * 4) as usize;
                let a = f32::from(src.rgba[s + 3]) * m;
                if a <= 0.0 {
                    continue;
                }
                let d = ((dy as u32 * self.width + dx as u32) * 4) as usize;
                for c in 0..4 {
                    let under = f32::from(self.rgba[d + c]);
                    self.rgba[d + c] = (f32::from(src.rgba[s + c]) * m + under * (1.0 - a / 255.0)).round().min(255.0) as u8;
                }
            }
        }
    }

    /// Una sombra suave debajo de lo pintado (de radio `blur`, algo bajada) y
    /// lo pintado encima. La sombra se recorta al tamaño de la imagen.
    fn shadowed(&self, blur: f32, strength: f32) -> Bitmap {
        let (w, h) = (self.width as usize, self.height as usize);
        let r = (blur / 2.0).round().max(1.0) as usize;
        let mut alpha: Vec<f32> = self.rgba.chunks_exact(4).map(|p| f32::from(p[3])).collect();
        // Dos pasadas de media en cada sentido: casi una gaussiana.
        let mut tmp = vec![0.0f32; w * h];
        for _ in 0..2 {
            for y in 0..h {
                for x in 0..w {
                    let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
                    tmp[y * w + x] = alpha[y * w + a..=y * w + b].iter().sum::<f32>() / (2 * r + 1) as f32;
                }
            }
            for y in 0..h {
                for x in 0..w {
                    let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
                    alpha[y * w + x] = (a..=b).map(|yy| tmp[yy * w + x]).sum::<f32>() / (2 * r + 1) as f32;
                }
            }
        }
        let drop = (blur * 0.45).round() as usize;
        let mut out = Bitmap::new(self.width, self.height);
        for y in drop..h {
            for x in 0..w {
                out.rgba[(y * w + x) * 4 + 3] = (alpha[(y - drop) * w + x] * strength).round().min(255.0) as u8;
            }
        }
        out.draw(self, 0, 0, |_, _| 1.0);
        out
    }

    /// Rectángulo redondeado de color, con el borde suavizado.
    fn fill_rounded(&mut self, (x, y, w, h): (f32, f32, f32, f32), radius: f32, rgb: u32, alpha: f32) {
        let mut fill = Bitmap::new(w.ceil() as u32, h.ceil() as u32);
        for py in 0..fill.height {
            for px in 0..fill.width {
                let a = rounded_coverage(px, py, w, h, radius) * alpha;
                let at = ((py * fill.width + px) * 4) as usize;
                let c = |shift: u32| (((rgb >> shift) & 0xFF) as f32 * a).round() as u8;
                fill.rgba[at..at + 4].copy_from_slice(&[c(16), c(8), c(0), (a * 255.0).round() as u8]);
            }
        }
        self.draw(&fill, x.round() as i32, y.round() as i32, |_, _| 1.0);
    }
}

/// Cuánto cubre un rectángulo redondeado de `w`×`h` el píxel (x, y).
fn rounded_coverage(x: u32, y: u32, w: f32, h: f32, radius: f32) -> f32 {
    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
    if cx > w || cy > h {
        return 0.0;
    }
    let dx = (radius - cx).max(cx - (w - radius)).max(0.0);
    let dy = (radius - cy).max(cy - (h - radius)).max(0.0);
    if radius > 0.0 { (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0) } else { 1.0 }
}

/// Una imagen (avatar, emoji) decodificada y escalada a `w`×`h`, premultiplicada.
fn picture(bytes: &[u8], w: u32, h: u32) -> Option<Bitmap> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let mut img = image::imageops::resize(&img, w.max(1), h.max(1), image::imageops::FilterType::Triangle);
    for px in img.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    Some(Bitmap { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

/// Un trozo del mensaje: una palabra o un emoji (con su imagen, si se puede leer).
enum Piece {
    Word(String),
    Emote(Option<std::sync::Arc<Vec<u8>>>),
}

/// Palabras y emojis del mensaje, en orden. Un emoji cuya imagen no se puede
/// leer se queda como su texto; uno sin bytes todavía, como un hueco.
fn pieces(text: &str, emotes: &[(std::ops::Range<usize>, std::sync::Arc<Vec<u8>>)]) -> Vec<Piece> {
    let mut out = Vec::new();
    let words = |part: &str, out: &mut Vec<Piece>| out.extend(part.split_whitespace().map(|w| Piece::Word(w.to_string())));
    let mut at = 0;
    for (range, bytes) in emotes {
        let (Some(before), true) = (text.get(at..range.start), text.is_char_boundary(range.end.min(text.len()))) else { continue };
        if !bytes.is_empty() && image::guess_format(bytes).is_err() {
            continue;
        }
        words(before, &mut out);
        out.push(Piece::Emote((!bytes.is_empty()).then(|| bytes.clone())));
        at = range.end;
    }
    words(text.get(at..).unwrap_or_default(), &mut out);
    out
}

/// Inicial del autor para su círculo (sin la @ de YouTube), en mayúscula.
fn initial(name: &str) -> Option<String> {
    let name = name.trim();
    let first = name.chars().find(|c| c.is_alphanumeric()).or_else(|| name.chars().next())?;
    Some(first.to_uppercase().collect())
}

type Emote = Option<std::sync::Arc<Vec<u8>>>;

/// Un mensaje partido en líneas de como mucho `inner` píxeles: en cada línea,
/// sus trozos (x, palabra pintada o emoji) y su ancho.
struct MessageLines {
    lines: Vec<(Vec<(f32, Option<Bitmap>, Option<Emote>)>, f32)>,
    emote: f32,
}

impl MessageLines {
    #[allow(clippy::too_many_arguments)]
    fn new(
        fonts: &mut FontSystem, cache: &mut SwashCache, text: &str, emotes: &[(std::ops::Range<usize>, std::sync::Arc<Vec<u8>>)],
        size: f32, family: Family<'_>, rgb: u32, inner: f32,
    ) -> Self {
        Self::after(fonts, cache, text, emotes, size, family, rgb, inner, 0.0)
    }

    /// Como `new`, pero la primera línea empieza en `lead` (detrás del nombre).
    #[allow(clippy::too_many_arguments)]
    fn after(
        fonts: &mut FontSystem, cache: &mut SwashCache, text: &str, emotes: &[(std::ops::Range<usize>, std::sync::Arc<Vec<u8>>)],
        size: f32, family: Family<'_>, rgb: u32, inner: f32, lead: f32,
    ) -> Self {
        let (emote, space) = ((size * 1.35).round(), (size * 0.28).round());
        let mut lines = Vec::new();
        let mut line: Vec<(f32, Option<Bitmap>, Option<Emote>)> = Vec::new();
        let mut x = lead;
        for piece in pieces(text, emotes) {
            let (bitmap, width, emote_bytes) = match piece {
                Piece::Word(word) => {
                    let (buffer, w, h) = layout_with(fonts, &word, size, family, Weight::MEDIUM);
                    let Some(b) = draw_buffer(fonts, cache, buffer, w, h, rgb) else { continue };
                    let w = b.width as f32;
                    (Some(b), w, None)
                }
                Piece::Emote(bytes) => (None, emote, Some(bytes)),
            };
            if x > 0.0 && x + space + width > inner {
                lines.push((std::mem::take(&mut line), x));
                x = 0.0;
            }
            let gap = if x > 0.0 { space } else { 0.0 };
            line.push((x + gap, bitmap, emote_bytes));
            x += gap + width;
        }
        if !line.is_empty() {
            lines.push((line, x));
        }
        Self { lines, emote }
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn line_height(&self, parts: &[(f32, Option<Bitmap>, Option<Emote>)]) -> f32 {
        parts.iter().map(|(_, b, _)| b.as_ref().map_or(self.emote, |b| b.height as f32)).fold(0.0, f32::max)
    }

    fn width(&self) -> f32 {
        self.lines.iter().map(|(_, w)| *w).fold(0.0, f32::max)
    }

    fn height(&self) -> f32 {
        self.lines.iter().map(|(parts, _)| self.line_height(parts)).sum()
    }

    /// Pinta las líneas desde (left, top) hacia abajo.
    fn draw(&self, card: &mut Bitmap, left: f32, mut top: f32) {
        for (parts, _) in &self.lines {
            let lh = self.line_height(parts);
            for (x, bitmap, emote_bytes) in parts {
                let at = (left + x) as i32;
                if let Some(b) = bitmap {
                    card.draw(b, at, (top + (lh - b.height as f32) / 2.0).round() as i32, |_, _| 1.0);
                } else if let Some(Some(bytes)) = emote_bytes
                    && let Some(img) = picture(bytes, self.emote as u32, self.emote as u32)
                {
                    card.draw(&img, at, (top + (lh - self.emote) / 2.0).round() as i32, |_, _| 1.0);
                }
            }
            top += lh;
        }
    }
}

/// Círculo del autor en (x, y) de diámetro `d`: su foto o, sin ella, su color
/// con la inicial (`letter`) encima.
fn draw_avatar(card: &mut Bitmap, (x, y): (f32, f32), d: f32, rgb: u32, photo: Option<&[u8]>, letter: Option<&Bitmap>) {
    card.fill_rounded((x, y, d, d), d / 2.0, rgb, 1.0);
    let circle = |px: u32, py: u32| rounded_coverage(px, py, d, d, d / 2.0);
    if let Some(face) = photo.and_then(|b| picture(b, d as u32, d as u32)) {
        card.draw(&face, x as i32, y as i32, circle);
    } else if let Some(letter) = letter {
        let (lx, ly) = (x + ((d - letter.width as f32) / 2.0).round(), y + ((d - letter.height as f32) / 2.0).round());
        card.draw(letter, lx as i32, ly as i32, |_, _| 1.0);
    }
}

fn word_bitmap(fonts: &mut FontSystem, cache: &mut SwashCache, text: &str, size: f32, family: Family<'_>, weight: Weight, rgb: u32) -> Option<Bitmap> {
    let (buffer, w, h) = layout_with(fonts, text, size, family, weight);
    draw_buffer(fonts, cache, buffer, w, h, rgb)
}

/// La tarjeta de un mensaje del chat, de como mucho `max_width` píxeles de
/// ancho: avatar (o inicial) y nombre en su color arriba, el mensaje debajo
/// con sus emojis, partido en líneas. Medidas como en Midulive.
pub fn chat_card(chat: &crate::config::ChatHighlight, size: f32, max_width: f32) -> Option<Bitmap> {
    let size = size.clamp(8.0, 400.0);
    let (pad_x, pad_y) = ((size * 0.7).round(), (size * 0.6).round());
    let avatar = (size * 1.2).round();
    let (beside, below) = ((size * 0.35).round(), (size * 0.35).round());
    let inner = (max_width - pad_x * 2.0).max(size * 4.0);
    let (background, text_rgb) = chat.background.map_or((CHAT_BACKGROUND, 0xFFFFFF), |rgb| (rgb, chat.color));

    let mut guard = FONTS.lock();
    let (fonts, cache) = &mut *guard;
    let sans = Family::SansSerif;
    let name = word_bitmap(fonts, cache, chat.name.trim(), size * 0.8, sans, Weight::BOLD, chat.color);
    let letter = initial(&chat.name).and_then(|c| word_bitmap(fonts, cache, &c, size * 0.62, sans, Weight::BOLD, background));
    let message = MessageLines::new(fonts, cache, &chat.text, &chat.emotes, size, sans, text_rgb, inner);
    drop(guard);
    if name.is_none() && message.is_empty() {
        return None;
    }
    let (header_w, header_h) = name.as_ref().map_or((0.0, 0.0), |n| (avatar + beside + n.width as f32, avatar.max(n.height as f32)));
    let spacing = if name.is_some() && !message.is_empty() { below } else { 0.0 };
    let (w, h) = (
        (header_w.max(message.width().min(inner)) + pad_x * 2.0).ceil(),
        (header_h + spacing + message.height() + pad_y * 2.0).ceil(),
    );
    let mut card = Bitmap::new(w as u32, h as u32);
    // Un Super Chat lleva su color sin transparencia.
    let alpha = if chat.background.is_some() { 1.0 } else { 0.92 };
    card.fill_rounded((0.0, 0.0, w, h), size * CHAT_RADIUS, background, alpha);
    if let Some(name) = &name {
        let top = pad_y + ((header_h - avatar) / 2.0).round();
        draw_avatar(&mut card, (pad_x, top), avatar, chat.color, chat.avatar.as_deref(), letter.as_ref());
        let ny = pad_y + ((header_h - name.height as f32) / 2.0).round();
        card.draw(name, (pad_x + avatar + beside) as i32, ny as i32, |_, _| 1.0);
    }
    message.draw(&mut card, pad_x, pad_y + header_h + spacing);
    Some(card)
}

fn family_of(font: CountdownFont) -> Family<'static> {
    match font {
        CountdownFont::System | CountdownFont::Rounded => Family::SansSerif,
        CountdownFont::Serif => Family::Serif,
        CountdownFont::Mono => Family::Monospace,
    }
}

/// La tarjeta de una alerta de Twitch, de como mucho `max_width` píxeles: la
/// foto del autor (o su inicial), su nombre y qué ha hecho («⭐ Suscripción de
/// nivel 1 · 5 meses»), y debajo su mensaje. Medidas como en Midulive.
pub fn alert_card(alert: &crate::config::TwitchAlert, style: &crate::config::TwitchAlertStyle, max_width: f32) -> Option<Bitmap> {
    use crate::config::TwitchAlertEvent;
    let size = style.size.clamp(8.0, 400.0);
    let (pad_x, pad_y) = ((size * 0.7).round(), (size * 0.6).round());
    let avatar = (size * 1.9).round();
    let (beside, below) = ((size * 0.45).round(), (size * 0.4).round());
    let inner = (max_width - pad_x * 2.0).max(size * 4.0);
    let family = family_of(style.font);
    let icon = match alert.event {
        TwitchAlertEvent::Subscription | TwitchAlertEvent::Resubscription => "⭐",
        TwitchAlertEvent::Gift => "🎁",
        TwitchAlertEvent::Follow => "💜",
        TwitchAlertEvent::Cheer => "💎",
        TwitchAlertEvent::Raid => "📣",
    };

    let mut guard = FONTS.lock();
    let (fonts, cache) = &mut *guard;
    let name = word_bitmap(fonts, cache, alert.name.trim(), size, family, Weight::BOLD, style.rgb)?;
    let title = word_bitmap(fonts, cache, &format!("{icon} {}", alert.title.trim()), size * 0.62, family, Weight::BOLD, style.rgb);
    let letter = initial(&alert.name).and_then(|c| word_bitmap(fonts, cache, &c, size * 0.95, Family::SansSerif, Weight::BOLD, CHAT_BACKGROUND));
    let message = if style.message {
        MessageLines::new(fonts, cache, &alert.text, &alert.emotes, size * 0.72, family, style.rgb, inner)
    } else {
        MessageLines { lines: Vec::new(), emote: 0.0 }
    };
    drop(guard);

    let (name_w, name_h) = (name.width as f32, name.height as f32);
    let (title_w, title_h) = title.as_ref().map_or((0.0, 0.0), |t| (t.width as f32, t.height as f32));
    let header_h = avatar.max(name_h + title_h);
    let header_w = avatar + beside + name_w.max(title_w);
    let spacing = if message.is_empty() { 0.0 } else { below };
    let (w, h) = (
        (header_w.max(message.width().min(inner)) + pad_x * 2.0).ceil(),
        (header_h + spacing + message.height() + pad_y * 2.0).ceil(),
    );
    let mut card = Bitmap::new(w as u32, h as u32);
    card.fill_rounded((0.0, 0.0, w, h), size * CHAT_RADIUS, style.bg_rgb, style.bg_opacity.clamp(0.0, 1.0));
    let circle_top = pad_y + ((header_h - avatar) / 2.0).round();
    draw_avatar(&mut card, (pad_x, circle_top), avatar, alert.color, alert.avatar.as_deref(), letter.as_ref());
    // Nombre y título, juntos y centrados junto al círculo.
    let left = pad_x + avatar + beside;
    let top = pad_y + ((header_h - name_h - title_h) / 2.0).round();
    card.draw(&name, left as i32, top as i32, |_, _| 1.0);
    if let Some(title) = &title {
        card.draw(title, left as i32, (top + name_h) as i32, |_, _| 1.0);
    }
    message.draw(&mut card, pad_x, pad_y + header_h + spacing);
    Some(card)
}

/// Logo de una plataforma para el chat (ya descodificado y a su tamaño).
fn platform_logo(platform: crate::config::Platform, size: u32) -> Option<Bitmap> {
    use crate::config::Platform;
    let file: &[u8] = match platform {
        Platform::Twitch => include_bytes!("../../resources/platforms/twitch.png"),
        Platform::YouTube => include_bytes!("../../resources/platforms/youtube.png"),
        _ => return None,
    };
    picture(file, size, size)
}

/// Un mensaje de la fuente «Chat», de como mucho `width` píxeles: el logo de su
/// plataforma, el nombre y el texto seguido, partido en líneas. Con fondo de
/// burbuja o sin fondo (y, si se pide, con sombra). Medidas como en Midulive.
pub fn feed_message(message: &crate::config::ChatMessage, style: &crate::config::ChatFeed, width: f32) -> Option<Bitmap> {
    use crate::config::ChatBackground;
    let chat = &message.content;
    let size = style.size.clamp(8.0, 400.0);
    // Un Super Chat lleva siempre su color.
    let fill = match (chat.background, style.background) {
        (Some(rgb), _) => Some((rgb, 1.0)),
        (None, ChatBackground::Bubbles) => Some((style.bg_rgb, style.bg_opacity.clamp(0.0, 1.0))),
        (None, _) => None,
    };
    let (text_rgb, name_rgb) = match chat.background {
        Some(_) => (chat.color, chat.color),
        None => (style.rgb, style.name_rgb.unwrap_or(chat.color)),
    };
    let shadow = if style.shadow && chat.background.is_none() { size * 0.2 } else { 0.0 };
    // Sin fondo, sólo el hueco para que la sombra no se corte.
    let (pad_x, pad_y) = match fill {
        Some(_) => ((size * 0.5).round(), (size * 0.32).round()),
        None => (shadow.ceil(), (shadow * 0.75).ceil()),
    };
    let family = family_of(style.font);
    let logo_size = (size * 0.9).round();
    let logo = if style.logos { platform_logo(message.platform, logo_size as u32) } else { None };
    let name_x = if logo.is_some() { logo_size + (size * 0.3).round() } else { 0.0 };
    let inner = (width - pad_x * 2.0).max(size);

    let mut guard = FONTS.lock();
    let (fonts, cache) = &mut *guard;
    let name = word_bitmap(fonts, cache, chat.name.trim(), size, family, Weight::BOLD, name_rgb);
    let lead = name_x + name.as_ref().map_or(0.0, |n| n.width as f32);
    let message_lines = MessageLines::after(fonts, cache, &chat.text, &chat.emotes, size, family, text_rgb, inner, lead);
    drop(guard);
    if name.is_none() && message_lines.is_empty() {
        return None;
    }
    // La primera línea es al menos tan alta como el nombre y el logo.
    let name_h = name.as_ref().map_or(0.0, |n| n.height as f32).max(if logo.is_some() { logo_size } else { 0.0 });
    let first = message_lines.lines.first().map_or(0.0, |(parts, _)| message_lines.line_height(parts)).max(name_h);
    let rest: f32 = message_lines.lines.iter().skip(1).map(|(parts, _)| message_lines.line_height(parts)).sum();
    let lines_w = message_lines.width().max(lead);
    let (w, h) = ((lines_w + pad_x * 2.0).min(width).ceil(), (first + rest + pad_y * 2.0).ceil());
    let mut card = Bitmap::new(w as u32, h as u32);
    if let Some((rgb, alpha)) = fill {
        card.fill_rounded((0.0, 0.0, w, h), style.bg_radius, rgb, alpha);
    }
    let centered = |height: f32| (pad_y + ((first - height) / 2.0).round()) as i32;
    if let Some(logo) = &logo {
        card.draw(logo, pad_x as i32, centered(logo.height as f32), |_, _| 1.0);
    }
    if let Some(name) = &name {
        card.draw(name, (pad_x + name_x) as i32, centered(name.height as f32), |_, _| 1.0);
    }
    // La primera línea, centrada en su alto; las demás, debajo.
    let mut lines = message_lines;
    if !lines.lines.is_empty() {
        let head = MessageLines { lines: vec![lines.lines.remove(0)], emote: lines.emote };
        let own = head.height();
        head.draw(&mut card, pad_x, pad_y + ((first - own) / 2.0).round());
    }
    lines.draw(&mut card, pad_x, pad_y + first);
    Some(if shadow > 0.0 { card.shadowed(shadow, 0.9) } else { card })
}

/// Las tarjetas apiladas en una imagen de `width` de ancho, la primera abajo
/// del todo, separadas por `gap`.
pub fn feed_column(rows: &[&Bitmap], width: u32, gap: u32) -> Option<Bitmap> {
    let height = rows.iter().map(|r| r.height + gap).sum::<u32>().checked_sub(gap)?;
    let mut column = Bitmap::new(width, height.max(1));
    let mut bottom = height as i32;
    for row in rows {
        bottom -= row.height as i32;
        column.draw(row, 0, bottom, |_, _| 1.0);
        bottom -= gap as i32;
    }
    Some(column)
}

/// Un panel de fondo redondeado de `w`×`h`.
pub fn panel(w: f32, h: f32, radius: f32, rgb: u32, alpha: f32) -> Bitmap {
    let mut b = Bitmap::new(w.max(1.0) as u32, h.max(1.0) as u32);
    b.fill_rounded((0.0, 0.0, w, h), radius, rgb, alpha);
    b
}

/// Lo que se ve al colocar la fuente «Chat» si el chat está vacío, en el
/// idioma de la interfaz. Nunca sale en el directo ni en la grabación.
pub fn sample_messages() -> Vec<crate::config::ChatMessage> {
    use crate::config::{ChatHighlight, ChatMessage, Platform};
    use crate::i18n::tr;
    [
        (Platform::Twitch, "ana_dev", 0xFF8FB1, tr("¡Hola a todos! 👋", "Hi everyone! 👋")),
        (Platform::YouTube, "@carlos", 0x7FB2FF, tr("¿Qué toca hoy?", "What's on today?")),
        (Platform::Twitch, "lucia", 0x6FE3C1, tr("Qué ganas de empezar 🔥", "Can't wait to get started 🔥")),
        (Platform::YouTube, "@pablo", 0xFFC46B, tr("Se ve y se oye perfecto, gracias por el directo", "Looks and sounds perfect, thanks for the stream")),
        (Platform::Twitch, "marta", 0xC4A1FF, tr("Saludos desde Barcelona", "Greetings from Barcelona")),
        (
            Platform::YouTube,
            tr("@ejemplo", "@example"),
            0xFF9D7A,
            tr("Así se verá tu chat. Estos mensajes no salen en el directo.", "This is how your chat will look. These messages never go out on stream."),
        ),
    ]
    .into_iter()
    .zip(1..)
    .map(|((platform, name, color, text), key)| ChatMessage {
        platform,
        content: std::sync::Arc::new(ChatHighlight { key, name: name.into(), color, text: text.into(), ..Default::default() }),
    })
    .collect()
}

/// La tarjeta de un rótulo: una barra de color a la izquierda y, junto a ella,
/// el título en negrita y debajo el subtítulo, sobre un fondo redondeado.
pub fn lower_third_card(l: &crate::config::LowerThird) -> Option<Bitmap> {
    let size = l.size.clamp(8.0, 400.0);
    let (pad_x, pad_y) = ((size * 0.55).round(), (size * 0.4).round());
    let bar = (size * 0.22).round().max(4.0);
    let between = (size * 0.08).round();
    let mut guard = FONTS.lock();
    let (fonts, cache) = &mut *guard;
    let sans = Family::SansSerif;
    let title = word_bitmap(fonts, cache, l.title.trim(), size, sans, Weight::BOLD, l.rgb);
    let subtitle = word_bitmap(fonts, cache, l.subtitle.trim(), (size * 0.58).round(), sans, Weight::MEDIUM, l.rgb);
    drop(guard);
    if title.is_none() && subtitle.is_none() {
        return None;
    }
    let dims = |b: &Option<Bitmap>| b.as_ref().map_or((0.0, 0.0), |b| (b.width as f32, b.height as f32));
    let ((tw, th), (sw, sh)) = (dims(&title), dims(&subtitle));
    let gap = if title.is_some() && subtitle.is_some() { between } else { 0.0 };
    let text_h = th + gap + sh;
    let (w, h) = ((bar + pad_x * 2.0 + tw.max(sw)).ceil(), (text_h + pad_y * 2.0).ceil());
    let radius = (size * 0.22).round();
    let mut card = Bitmap::new(w as u32, h as u32);
    card.fill_rounded((0.0, 0.0, w, h), radius, l.bg_rgb, l.bg_opacity.clamp(0.0, 1.0));
    // La barra va pegada al borde izquierdo, del alto de la tarjeta.
    card.fill_rounded((0.0, 0.0, bar + radius, h), radius, l.accent_rgb, 1.0);
    card.fill_rounded((bar, 0.0, radius, h), 0.0, l.bg_rgb, 1.0);
    if l.bg_opacity < 1.0 {
        // Sin dejar el trozo tapado más opaco que el resto del fondo.
        let mut redo = Bitmap::new(w as u32, h as u32);
        redo.fill_rounded((0.0, 0.0, w, h), radius, l.bg_rgb, l.bg_opacity.clamp(0.0, 1.0));
        for y in 0..card.height {
            for x in bar as u32..(bar + radius) as u32 {
                let at = ((y * card.width + x) * 4) as usize;
                card.rgba[at..at + 4].copy_from_slice(&redo.rgba[at..at + 4]);
            }
        }
    }
    let left = (bar + pad_x) as i32;
    if let Some(t) = &title {
        card.draw(t, left, pad_y as i32, |_, _| 1.0);
    }
    if let Some(s) = &subtitle {
        // Algo más suave que el título.
        card.draw(s, left, (pad_y + th + gap) as i32, |_, _| 0.78);
    }
    Some(card)
}

#[cfg(test)]
mod tests {
    /// `JOELIVE_DUMP=/carpeta cargo test dumps_alert_cards -- --ignored`: una imagen por tipo de alerta.
    #[test]
    #[ignore]
    fn dumps_alert_cards() {
        use crate::config::{TwitchAlert, TwitchAlertEvent as E, TwitchAlertStyle};
        let dir = std::path::PathBuf::from(std::env::var("JOELIVE_DUMP").expect("JOELIVE_DUMP"));
        let cards = [
            (E::Follow, "Nuevo seguidor", ""),
            (E::Cheer, "Manda 250 bits", "Cheer250 para el tema de ayer"),
            (E::Raid, "Raid con 42 espectadores", ""),
            (E::Resubscription, "Suscripción de nivel 1 · 12 meses", "¡Un año ya!"),
        ];
        for (i, (event, title, text)) in cards.into_iter().enumerate() {
            let alert = TwitchAlert { key: 1, event, name: "anark0x".into(), color: 0xBF94FF, title: title.into(), text: text.into(), ..TwitchAlert::default() };
            let card = super::alert_card(&alert, &TwitchAlertStyle::default(), 900.0).expect("tarjeta");
            image::RgbaImage::from_raw(card.width, card.height, card.rgba).unwrap().save(dir.join(format!("alerta-{i}.png"))).unwrap();
        }
    }
}
