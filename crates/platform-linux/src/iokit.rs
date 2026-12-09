//! Uso de la GPU. En macOS sale de IOKit; en Linux, más adelante, de
//! `/sys/class/drm` (i915/xe) o de las estadísticas del driver.

pub fn accelerator_utilization(_registry_id: Option<u64>) -> Option<f32> {
    None
}
