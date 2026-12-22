// SPDX-License-Identifier: GPL-3.0-only
//! CPU y memoria que gasta la app, para la barra de estado.

use std::time::{Duration, Instant};

#[derive(Default)]
pub struct UsageSampler {
    last: Option<(Instant, f64)>,
    cpu: f32,
    mem: f32,
}

impl UsageSampler {
    /// Porcentaje de CPU (100 = un núcleo entero) desde la medida anterior y
    /// MB de memoria. Mide como mucho una vez por segundo.
    pub fn sample(&mut self) -> (f32, f32) {
        let now = Instant::now();
        if self.last.is_some_and(|(t, _)| now.saturating_duration_since(t) < Duration::from_millis(900)) {
            return (self.cpu, self.mem);
        }
        let total = platform::process::cpu_time_secs();
        if let Some((t, before)) = self.last {
            self.cpu = ((total - before).max(0.0) / now.saturating_duration_since(t).as_secs_f64() * 100.0) as f32;
        }
        self.last = Some((now, total));
        if let Some(bytes) = platform::process::phys_footprint() {
            self.mem = bytes as f32 / (1024.0 * 1024.0);
        }
        (self.cpu, self.mem)
    }
}
