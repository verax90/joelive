//! Hilos del proceso.

/// Ejecuta `work` en un hilo propio llamado `name`. Un pánico se queda en ese
/// hilo (lo registra el hook de pánicos) y no tumba la app.
pub fn spawn_detached(name: &str, work: impl FnOnce() + Send + 'static) {
    let clean: String = name.chars().filter(|&c| c != '\0').collect();
    if let Err(e) = std::thread::Builder::new().name(clean).spawn(work) {
        log::error!("No se pudo crear el hilo {name}: {e}");
    }
}

/// Si sigue en marcha el proceso `pid`.
pub fn is_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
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
/// Los `sysctl` de macOS que usa la app, leídos de `/proc`.
pub fn sysctl_string(name: &str) -> Option<String> {
    match name {
        "machdep.cpu.brand_string" => cpuinfo_field("model name").into_iter().next(),
        _ => None,
    }
}

/// Los `sysctl` numéricos de macOS que usa la app, leídos de `/proc`. Las
/// páginas libres se dan en páginas de `hw.pagesize` (4 KiB) como en macOS.
pub fn sysctl_u64(name: &str) -> Option<u64> {
    const PAGE: u64 = 4096;
    match name {
        "hw.memsize" => meminfo_kib("MemTotal").map(|k| k * 1024),
        "hw.pagesize" => Some(PAGE),
        "vm.page_free_count" => meminfo_kib("MemAvailable").map(|k| k * 1024 / PAGE),
        "hw.logicalcpu" => std::thread::available_parallelism().ok().map(|n| n.get() as u64),
        "hw.physicalcpu" => {
            // Pares (paquete, núcleo) distintos; sin ellos (algunas VM), los lógicos.
            let ids: std::collections::HashSet<_> = cpuinfo_field("physical id")
                .into_iter()
                .zip(cpuinfo_field("core id"))
                .collect();
            (!ids.is_empty()).then_some(ids.len() as u64).or_else(|| sysctl_u64("hw.logicalcpu"))
        }
        _ => None,
    }
}

fn cpuinfo_field(key: &str) -> Vec<String> {
    std::fs::read_to_string("/proc/cpuinfo")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().to_string())
        .collect()
}

fn meminfo_kib(key: &str) -> Option<u64> {
    std::fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':')?.trim().strip_suffix("kB")?.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_machine_from_proc() {
        assert!(super::sysctl_u64("hw.memsize").unwrap() > 512 << 20);
        assert!(super::sysctl_u64("vm.page_free_count").unwrap() > 0);
        let (physical, logical) = (super::sysctl_u64("hw.physicalcpu").unwrap(), super::sysctl_u64("hw.logicalcpu").unwrap());
        assert!(physical >= 1 && physical <= logical, "{physical} físicos, {logical} lógicos");
        assert!(!super::sysctl_string("machdep.cpu.brand_string").unwrap().is_empty());
    }
}
