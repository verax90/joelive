//! Lectura rápida de memoria de la GPU sin caché.
//!
//! Los búferes de lectura que da wgpu en las gráficas Intel son memoria
//! «write-combining»: la CPU la lee sin caché, a unos 100-200 MB/s con una
//! copia normal (30 ms por fotograma de 720p). Las cargas «streaming» de
//! SSE4.1 (`movntdqa`) están hechas para esa memoria y la leen varias veces
//! más rápido.

/// Copia `src` en `dst` (mismo tamaño). Usa cargas streaming si la CPU tiene
/// SSE4.1; si no, una copia normal.
pub fn copy_from_gpu(src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len(), "copy_from_gpu: tamaños distintos");
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("sse4.1") {
        // SAFETY: la CPU tiene SSE4.1 (comprobado justo antes), que es lo único
        // que exige `copy_sse41` además de lo que ya garantizan los slices.
        unsafe { copy_sse41(src, dst) };
        return;
    }
    dst.copy_from_slice(src);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn copy_sse41(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    let n = src.len();
    // Hasta que `src` esté alineado a 16 bytes, copia normal.
    let head = src.as_ptr().align_offset(16).min(n);
    dst[..head].copy_from_slice(&src[..head]);
    let mut i = head;
    while i + 64 <= n {
        // SAFETY: `i + 64 <= n`, así que los cuatro bloques de 16 bytes están
        // dentro de `src` y de `dst` (mismo tamaño). `src + i` está alineado a
        // 16 (lo está `src + head` y se avanza de 64 en 64), como pide
        // `movntdqa`; las escrituras no necesitan alineación (`storeu`).
        unsafe {
            let s = src.as_ptr().add(i).cast::<__m128i>();
            let d = dst.as_mut_ptr().add(i).cast::<__m128i>();
            let a = _mm_stream_load_si128(s);
            let b = _mm_stream_load_si128(s.add(1));
            let c = _mm_stream_load_si128(s.add(2));
            let e = _mm_stream_load_si128(s.add(3));
            _mm_storeu_si128(d, a);
            _mm_storeu_si128(d.add(1), b);
            _mm_storeu_si128(d.add(2), c);
            _mm_storeu_si128(d.add(3), e);
        }
        i += 64;
    }
    dst[i..].copy_from_slice(&src[i..]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn copies_every_byte_with_any_alignment_and_length() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7 + 3) as u8).collect();
        for start in 0..17 {
            for len in [0, 1, 15, 16, 63, 64, 65, 1000, 9_000] {
                let src = &data[start..start + len];
                let mut dst = vec![0u8; len];
                super::copy_from_gpu(src, &mut dst);
                assert_eq!(src, &dst[..], "start {start} len {len}");
            }
        }
    }
}
