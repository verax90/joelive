//! Utilidades comunes del motor.

/// Imagen de un lienzo, en BGRA. En macOS es un `CVPixelBuffer` respaldado por
/// IOSurface que comparten la GPU y la UI; en Linux, de momento, memoria normal.
#[derive(Clone, Debug)]
pub struct PixelBuffer {
    width: usize,
    height: usize,
    bgra: std::sync::Arc<Vec<u8>>,
}

impl PixelBuffer {
    pub fn new(width: usize, height: usize, bgra: std::sync::Arc<Vec<u8>>) -> Self {
        Self { width, height, bgra }
    }

    /// ¿Es el mismo fotograma, no sólo uno igual?
    pub fn same(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.bgra, &other.bgra)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn bgra(&self) -> &[u8] {
        &self.bgra
    }
}

/// Rejilla común de presentación. Calcula cada límite desde el origen para que
/// 60 fotogramas duren exactamente un segundo, también tras horas de emisión.
pub fn video_ticks(at: std::time::Instant, fps: u32) -> (u64, std::time::Instant, std::time::Instant) {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(|| at);
    let fps = u128::from(fps.max(1));
    let index = at.saturating_duration_since(origin).as_nanos() * fps / 1_000_000_000;
    let boundary = |i: u128| origin + Duration::from_nanos((i * 1_000_000_000).div_ceil(fps) as u64);
    (index as u64, boundary(index), boundary(index + 1))
}

/// Tiempo monotónico en nanosegundos.
pub fn now_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
