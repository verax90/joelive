//! Joelive: el preview en Linux.
//!
//! En macOS el preview es un `CVPixelBuffer` que se pinta como superficie, sin
//! copias. En Linux el motor da cada lienzo en BGRA y aquí se pinta como imagen
//! de GPUI (que guarda las imágenes en BGRA: no hay conversión). Cada fotograma
//! es una imagen nueva en el atlas de la GPU, así que las de los fotogramas
//! anteriores se liberan para no acumularlas.

use crate::engine::sys::PixelBuffer;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

/// Imágenes ya pintadas (dos lienzos, y margen para el fotograma en curso).
const KEEP: usize = 4;

thread_local! {
    static PAINTED: RefCell<VecDeque<(PixelBuffer, Arc<RenderImage>)>> = RefCell::default();
}

pub fn paint(window: &mut Window, bounds: Bounds<Pixels>, frame: &PixelBuffer) {
    // La ventana se repinta por más cosas (el ratón, un menú): el mismo fotograma
    // ya está en la GPU.
    let known = PAINTED.with(|painted| painted.borrow().iter().find(|(f, _)| f.same(frame)).map(|(_, image)| image.clone()));
    if let Some(image) = known {
        if let Err(e) = window.paint_image(bounds, bounds, Corners::default(), image, 0, false) {
            log::warn!("No se pudo pintar el preview: {e}");
        }
        return;
    }
    let (w, h) = (frame.width() as u32, frame.height() as u32);
    let Some(buffer) = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(w, h, frame.bgra().to_vec()) else {
        return;
    };
    let image = Arc::new(RenderImage::new([image::Frame::new(buffer)]));
    if let Err(e) = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false) {
        log::warn!("No se pudo pintar el preview: {e}");
    }
    PAINTED.with(|painted| {
        let mut painted = painted.borrow_mut();
        painted.push_back((frame.clone(), image));
        while painted.len() > KEEP {
            if let Some((_, old)) = painted.pop_front() {
                let _ = window.drop_image(old);
            }
        }
    });
}
