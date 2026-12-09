//! Uso de la GPU. En macOS sale de IOKit; en Linux, del tiempo que la GPU
//! pasa en reposo (RC6) según el driver i915: `rc6_residency_ms` de cada GT.
//! En Intel recientes `gt0` es el render y `gt1` el de vídeo (el codificador):
//! el uso es el del más ocupado.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Última lectura: instante y reposo acumulado (ms) de cada GT.
static LAST: Mutex<Option<(Instant, Vec<u64>)>> = Mutex::new(None);

fn residency() -> Option<Vec<u64>> {
    let gts: Vec<u64> = std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name().to_string_lossy().strip_prefix("card").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })
        .flat_map(|card| std::fs::read_dir(card.path().join("gt")).into_iter().flatten().flatten())
        .filter_map(|gt| std::fs::read_to_string(gt.path().join("rc6_residency_ms")).ok()?.trim().parse().ok())
        .collect();
    (!gts.is_empty()).then_some(gts)
}

/// Porcentaje de uso desde la lectura anterior (en la primera, durante 100 ms).
/// `None` sin driver que lo publique.
pub fn accelerator_utilization(_registry_id: Option<u64>) -> Option<f32> {
    let mut last = LAST.lock().ok()?;
    if last.is_none() {
        *last = Some((Instant::now(), residency()?));
        std::thread::sleep(Duration::from_millis(100));
    }
    let now = (Instant::now(), residency()?);
    let (then, before) = last.replace(now.clone())?;
    let elapsed_ms = now.0.duration_since(then).as_secs_f64() * 1000.0;
    if elapsed_ms <= 0.0 || before.len() != now.1.len() {
        return None;
    }
    let busiest = before
        .iter()
        .zip(&now.1)
        .map(|(a, b)| 1.0 - (b.saturating_sub(*a) as f64 / elapsed_ms).min(1.0))
        .fold(0.0f64, f64::max);
    Some((busiest * 100.0) as f32)
}
