// SPDX-License-Identifier: GPL-3.0-only
//! La imagen, el GIF o el vídeo que acompaña a una alerta de Twitch: se abre
//! cuando sale la alerta y se pinta encima de su tarjeta. El vídeo suena en la
//! mezcla del directo; el GIF se anima aquí, con la crate `image`.

use super::audio::Mixer;
use super::capture::Frame;
use super::video::VideoPlayer;
use anyhow::{Context, Result, bail};
use image::AnimationDecoder;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Id con el que viaja entre los vídeos de un fotograma (ninguna fuente lo usa).
pub const ALERT_MEDIA: u64 = u64::MAX;
/// Un GIF más largo se corta: cada fotograma va descomprimido en memoria.
const MAX_GIF_FRAMES: usize = 240;
const MAX_SIDE: u32 = 1920;

pub enum AlertMedia {
    Video(VideoPlayer),
    /// Imagen fija (un fotograma) o GIF: cada fotograma y lo que dura.
    Stills { frames: Vec<(Frame, Duration)>, total: Duration, since: Instant },
}

impl AlertMedia {
    /// `muted`: el vídeo no suena en la mezcla (alertas de prueba).
    pub fn open(path: &str, muted: bool, mixer: &Mixer) -> Result<Self> {
        let path = path.trim();
        let extension = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        match extension.as_str() {
            "gif" => Self::gif(path),
            "png" | "jpg" | "jpeg" | "webp" => {
                let image = image::open(path).with_context(|| format!("no se pudo abrir «{path}»"))?.to_rgba8();
                Ok(Self::stills(vec![(frame_of(image)?, Duration::from_secs(1))]))
            }
            // Una vez: si dura menos que la alerta, se queda en su último fotograma.
            _ => Ok(Self::Video(VideoPlayer::start(path, false, muted, mixer)?)),
        }
    }

    fn gif(path: &str) -> Result<Self> {
        let file = std::io::BufReader::new(std::fs::File::open(path).with_context(|| format!("no se pudo abrir «{path}»"))?);
        let decoder = image::codecs::gif::GifDecoder::new(file).with_context(|| format!("«{path}» no es un GIF"))?;
        let mut frames = Vec::new();
        for frame in decoder.into_frames().take(MAX_GIF_FRAMES) {
            let frame = frame.with_context(|| format!("GIF dañado: «{path}»"))?;
            let (ms, per) = frame.delay().numer_denom_ms();
            // Los GIF sin tiempo (0) van a 10 por segundo, como en los navegadores.
            let delay = Duration::from_millis(u64::from(ms / per.max(1))).max(Duration::from_millis(20));
            let delay = if ms == 0 { Duration::from_millis(100) } else { delay };
            frames.push((frame_of(frame.into_buffer())?, delay));
        }
        if frames.is_empty() {
            bail!("«{path}» no tiene fotogramas");
        }
        Ok(Self::stills(frames))
    }

    fn stills(frames: Vec<(Frame, Duration)>) -> Self {
        let total = frames.iter().map(|(_, delay)| *delay).sum();
        Self::Stills { frames, total, since: Instant::now() }
    }

    /// El fotograma que toca en `now`.
    pub fn latest(&self, now: Instant) -> Option<Frame> {
        match self {
            Self::Video(player) => player.latest(),
            Self::Stills { frames, total, since } => {
                let nanos = total.as_nanos().max(1);
                let mut at = Duration::from_nanos((now.saturating_duration_since(*since).as_nanos() % nanos) as u64);
                for (frame, delay) in frames {
                    if at < *delay {
                        return Some(frame.clone());
                    }
                    at -= *delay;
                }
                frames.last().map(|(frame, _)| frame.clone())
            }
        }
    }
}

/// RGBA recto a BGRA con el alfa premultiplicado, como el resto de fuentes.
fn frame_of(image: image::RgbaImage) -> Result<Frame> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        bail!("imagen de {width}×{height}: el máximo es {MAX_SIDE} px de lado");
    }
    let bgra = super::browser::to_premultiplied_bgra(image.as_raw());
    Ok(Frame { width: width as usize, height: height as usize, bgra: Arc::new(bgra) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `JOELIVE_DUMP=/ruta/a.gif cargo test dumps_a_gif -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dumps_a_gif() {
        let Ok(path) = std::env::var("JOELIVE_DUMP") else { return };
        let mixer = Mixer::start();
        let media = AlertMedia::open(&path, true, &mixer).unwrap();
        let AlertMedia::Stills { frames, total, .. } = &media else { panic!("no es un GIF") };
        println!("{} fotogramas, {total:?}", frames.len());
        for (frame, delay) in frames.iter().take(4) {
            let at = (frame.height / 2 * frame.width + frame.width / 2) * 4;
            println!("{}×{} {delay:?} centro={:?} opacos={}", frame.width, frame.height, &frame.bgra[at..at + 4], frame.bgra.chunks(4).filter(|p| p[3] > 0).count());
        }
        mixer.shutdown();
    }

    #[test]
    fn a_gif_cycles_through_its_frames_and_keeps_transparency() {
        let dir = std::env::temp_dir().join(format!("joelive-alert-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dos.gif");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut encoder = image::codecs::gif::GifEncoder::new(file);
            for rgba in [[255, 0, 0, 255], [0, 0, 0, 0]] {
                let image = image::RgbaImage::from_pixel(4, 2, image::Rgba(rgba));
                let delay = image::Delay::from_saturating_duration(Duration::from_millis(100));
                encoder.encode_frame(image::Frame::from_parts(image, 0, 0, delay)).unwrap();
            }
        }
        let mixer = Mixer::start();
        let media = AlertMedia::open(path.to_str().unwrap(), true, &mixer).unwrap();
        let AlertMedia::Stills { since, total, .. } = &media else { panic!("un GIF no es un vídeo") };
        assert_eq!(*total, Duration::from_millis(200));
        let pixel = |after: u64| media.latest(*since + Duration::from_millis(after)).map(|f| (f.width, f.height, f.bgra[..4].to_vec()));
        // BGRA: el rojo queda en el tercer byte.
        assert_eq!(pixel(10), Some((4, 2, vec![0, 0, 255, 255])));
        assert_eq!(pixel(150), Some((4, 2, vec![0, 0, 0, 0])));
        assert_eq!(pixel(210), Some((4, 2, vec![0, 0, 255, 255])), "vuelve a empezar");
        mixer.shutdown();
        std::fs::remove_dir_all(dir).ok();
    }
}
