//! «Quitar el fondo» de la cámara: el modelo de segmentación de selfies de
//! MediaPipe (landscape, 256×144) dice qué parte de la imagen es la persona y
//! esa máscara se usa como alfa del fotograma.
//!
//! El modelo es diminuto (unos 2 ms por fotograma en un núcleo). Su máscara es
//! de baja resolución: se suaviza en el tiempo (sin parpadeos), se escala con
//! interpolación bilineal y se endurece un poco el borde para que no quede un
//! halo del fondo.

use super::capture::Frame;
use anyhow::{Context, Result};
use std::sync::Arc;
use tract_onnx::prelude::*;

const MODEL: &[u8] = include_bytes!("../../resources/models/selfie_segmenter_landscape.onnx");
pub const MASK_W: usize = 256;
pub const MASK_H: usize = 144;

type Plan = Arc<TypedRunnableModel>;

pub struct Segmenter {
    plan: Plan,
    /// La máscara anterior, para suavizar entre fotogramas.
    previous: Option<Vec<f32>>,
}

impl Segmenter {
    pub fn new() -> Result<Self> {
        let plan = tract_onnx::onnx()
            .model_for_read(&mut std::io::Cursor::new(MODEL))
            .context("modelo de segmentación")?
            .with_input_fact(0, f32::fact([1, 3, MASK_H, MASK_W]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { plan, previous: None })
    }

    /// La máscara de `frame` (MASK_W×MASK_H, 0 fondo … 1 persona).
    pub fn mask(&mut self, frame: &Frame) -> Result<Vec<f32>> {
        let input = downscale(frame);
        let output = self.plan.run(tvec!(input.into_tvalue()))?;
        let mut mask: Vec<f32> = output[0].try_as_plain_ram()?.as_slice::<f32>()?.to_vec();
        // Suavizado en el tiempo: quita el parpadeo del borde sin arrastrar los movimientos.
        if let Some(previous) = &self.previous {
            for (m, p) in mask.iter_mut().zip(previous) {
                let change = (*m - p).abs();
                // Si cambia mucho (te mueves), manda el nuevo; si poco, se promedia.
                let keep = if change > 0.3 { 0.0 } else { 0.5 };
                *m = *m * (1.0 - keep) + p * keep;
            }
        }
        self.previous = Some(mask.clone());
        Ok(mask)
    }
}

/// El fotograma a MASK_W×MASK_H en RGB de 0 a 1 (planos), muestreando el
/// centro de cada celda: es la entrada del modelo.
fn downscale(frame: &Frame) -> Tensor {
    let (fw, fh) = (frame.width, frame.height);
    let mut planes = vec![0f32; 3 * MASK_W * MASK_H];
    for y in 0..MASK_H {
        // Media de 2×2 puntos por celda: menos ruido que un único punto.
        for x in 0..MASK_W {
            let mut rgb = [0f32; 3];
            for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let sx = (((x as f32 + dx) * fw as f32 / MASK_W as f32) as usize).min(fw - 1);
                let sy = (((y as f32 + dy) * fh as f32 / MASK_H as f32) as usize).min(fh - 1);
                let at = (sy * fw + sx) * 4;
                // BGRA.
                rgb[0] += f32::from(frame.bgra[at + 2]);
                rgb[1] += f32::from(frame.bgra[at + 1]);
                rgb[2] += f32::from(frame.bgra[at]);
            }
            for c in 0..3 {
                planes[c * MASK_W * MASK_H + y * MASK_W + x] = rgb[c] / (4.0 * 255.0);
            }
        }
    }
    tract_ndarray::Array4::from_shape_vec((1, 3, MASK_H, MASK_W), planes).expect("tamaño de la entrada").into()
}

/// El fotograma con el fondo transparente: alfa de la máscara escalada
/// (bilineal) y algo endurecida, y el color premultiplicado.
pub fn cut_out(frame: &Frame, mask: &[f32]) -> Frame {
    let (fw, fh) = (frame.width, frame.height);
    let mut out = vec![0u8; fw * fh * 4];
    let (sx, sy) = (MASK_W as f32 / fw as f32, MASK_H as f32 / fh as f32);
    let at = |x: usize, y: usize| mask[y.min(MASK_H - 1) * MASK_W + x.min(MASK_W - 1)];
    for y in 0..fh {
        let my = ((y as f32 + 0.5) * sy - 0.5).max(0.0);
        let (y0, ty) = (my as usize, my.fract());
        let row = &frame.bgra[y * fw * 4..(y + 1) * fw * 4];
        let out_row = &mut out[y * fw * 4..(y + 1) * fw * 4];
        for x in 0..fw {
            let mx = ((x as f32 + 0.5) * sx - 0.5).max(0.0);
            let (x0, tx) = (mx as usize, mx.fract());
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            let m = top * (1.0 - ty) + bottom * ty;
            // Borde más definido: de 0,3 a 0,7 pasa de fondo a persona.
            let t = ((m - 0.3) / 0.4).clamp(0.0, 1.0);
            let a = t * t * (3.0 - 2.0 * t);
            let i = x * 4;
            let scale = |v: u8| (f32::from(v) * a).round() as u8;
            out_row[i] = scale(row[i]);
            out_row[i + 1] = scale(row[i + 1]);
            out_row[i + 2] = scale(row[i + 2]);
            out_row[i + 3] = (a * 255.0).round() as u8;
        }
    }
    Frame { width: fw, height: fh, bgra: Arc::new(out) }
}

/// Un hilo por cámara con «Quitar el fondo»: recorta cada fotograma nuevo y
/// deja el último recorte listo para el compositor. Se para al soltarlo.
pub struct Cutter {
    latest: Arc<parking_lot::Mutex<Option<Frame>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Cutter {
    /// `source` da el último fotograma de la cámara.
    pub fn start(name: &str, source: impl Fn() -> Option<Frame> + Send + 'static) -> Result<Self> {
        let latest = Arc::new(parking_lot::Mutex::new(None));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut segmenter = Segmenter::new()?;
        let (out, stopped) = (latest.clone(), stop.clone());
        std::thread::Builder::new().name(format!("joelive-cutout-{name}")).spawn(move || {
            let mut last: Option<Arc<Vec<u8>>> = None;
            while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                let frame = source().filter(|f| last.as_ref().is_none_or(|l| !Arc::ptr_eq(l, &f.bgra)));
                let Some(frame) = frame else {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    continue;
                };
                last = Some(frame.bgra.clone());
                match segmenter.mask(&frame) {
                    Ok(mask) => *out.lock() = Some(cut_out(&frame, &mask)),
                    Err(e) => {
                        log::warn!("Recorte del fondo: {e:#}");
                        return;
                    }
                }
            }
        })?;
        Ok(Self { latest, stop })
    }

    pub fn latest(&self) -> Option<Frame> {
        self.latest.lock().clone()
    }
}

impl Drop for Cutter {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Frame {
        let mut bgra = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                bgra.extend(pixel(x, y));
            }
        }
        Frame { width: w, height: h, bgra: Arc::new(bgra) }
    }

    /// El modelo carga y responde rápido; sin persona (una pared lisa) casi todo es fondo.
    #[test]
    fn model_runs_fast_and_a_plain_wall_is_background() {
        let mut seg = Segmenter::new().unwrap();
        let wall = frame(1280, 720, |_, _| [180, 190, 200, 255]);
        seg.mask(&wall).unwrap();
        let t = std::time::Instant::now();
        let runs = 20;
        let mut mask = Vec::new();
        for _ in 0..runs {
            mask = seg.mask(&wall).unwrap();
        }
        let each = t.elapsed() / runs;
        eprintln!("segmentación: {each:?} por fotograma");
        assert_eq!(mask.len(), MASK_W * MASK_H);
        let person = mask.iter().filter(|m| **m > 0.5).count() as f32 / mask.len() as f32;
        assert!(person < 0.05, "pared: {person}");
        assert!(each < std::time::Duration::from_millis(if cfg!(debug_assertions) { 200 } else { 15 }), "{each:?}");
    }

    /// El hilo recorta los fotogramas nuevos y se para al soltarlo.
    #[test]
    fn cutter_cuts_new_frames() {
        let source = frame(640, 360, |_, _| [180, 190, 200, 255]);
        let cutter = Cutter::start("test", move || Some(source.clone())).unwrap();
        let t = std::time::Instant::now();
        while cutter.latest().is_none() && t.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let out = cutter.latest().expect("recorte");
        assert_eq!((out.width, out.height), (640, 360));
        // Una pared lisa: transparente.
        assert!(out.bgra.chunks(4).filter(|p| p[3] > 128).count() < 640 * 360 / 20);
    }

    /// Para mirar el recorte de una foto: JOELIVE_TEST_CUTOUT=foto.jpg escribe
    /// foto.jpg.cutout.png (el recorte sobre verde).
    #[test]
    #[ignore = "necesita una foto: JOELIVE_TEST_CUTOUT"]
    fn cutout_of_a_photo() {
        let path = std::env::var("JOELIVE_TEST_CUTOUT").unwrap();
        let img = image::open(&path).unwrap().to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let f = frame(w, h, |x, y| {
            let p = img.get_pixel(x as u32, y as u32).0;
            [p[2], p[1], p[0], 255]
        });
        let mut seg = Segmenter::new().unwrap();
        let out = cut_out(&f, &seg.mask(&f).unwrap());
        let mut png = image::RgbaImage::new(w as u32, h as u32);
        for (i, p) in png.pixels_mut().enumerate() {
            let c = &out.bgra[i * 4..i * 4 + 4];
            let a = 255 - u16::from(c[3]);
            // Premultiplicado sobre verde.
            *p = image::Rgba([c[2], (u16::from(c[1]) + a).min(255) as u8, c[0], 255]);
        }
        png.save(format!("{path}.cutout.png")).unwrap();
    }

    /// La máscara pasa al alfa (y el color queda premultiplicado).
    #[test]
    fn cut_out_uses_the_mask_as_alpha() {
        let f = frame(512, 288, |_, _| [100, 150, 200, 255]);
        // Mitad izquierda persona, mitad derecha fondo.
        let mask: Vec<f32> = (0..MASK_W * MASK_H).map(|i| if i % MASK_W < MASK_W / 2 { 1.0 } else { 0.0 }).collect();
        let out = cut_out(&f, &mask);
        let px = |x: usize, y: usize| &out.bgra[(y * 512 + x) * 4..(y * 512 + x) * 4 + 4];
        assert_eq!(px(10, 100), &[100, 150, 200, 255]);
        assert_eq!(px(500, 100), &[0, 0, 0, 0]);
    }
}
