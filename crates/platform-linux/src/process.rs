//! Hilos del proceso.

/// Ejecuta `work` en un hilo propio llamado `name`. Un pánico se queda en ese
/// hilo (lo registra el hook de pánicos) y no tumba la app.
pub fn spawn_detached(name: &str, work: impl FnOnce() + Send + 'static) {
    let clean: String = name.chars().filter(|&c| c != '\0').collect();
    if let Err(e) = std::thread::Builder::new().name(clean).spawn(work) {
        log::error!("No se pudo crear el hilo {name}: {e}");
    }
}

/// Clase de calidad de servicio (QoS) de un hilo. Misma API que en macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadQos {
    UserInteractive,
    UserInitiated,
    Utility,
}

/// En Linux todavía no cambia nada (más adelante: prioridad o `SCHED_*`).
pub fn set_thread_qos(_qos: ThreadQos) -> bool {
    false
}

/// `sysctl` es de macOS/BSD: en Linux no hay ninguna de esas claves.
pub fn sysctl_string(_name: &str) -> Option<String> {
    None
}

pub fn sysctl_u64(_name: &str) -> Option<u64> {
    None
}
