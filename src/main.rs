// SPDX-License-Identifier: GPL-3.0-only
// Copyright © 2026 Miguel Ángel Durán (midudev). Additional terms under
// section 7 of the license (attribution, trademarks): see NOTICE.md.
//! Midulive: alternativa nativa a OBS para macOS. Todo el código `unsafe` (FFI con
//! los frameworks del sistema) vive en `crates/platform`, tras APIs seguras.
#![forbid(unsafe_code)]

// Joelive: en Linux, `platform` es crates/platform-linux (misma API que la de macOS).
#[cfg(target_os = "linux")]
extern crate platform_linux as platform;

#[macro_use]
mod i18n;
mod config;
// Joelive: en Linux el motor es otro (src/engine_linux), con la misma API para la UI.
#[cfg_attr(target_os = "linux", path = "engine_linux/mod.rs")]
mod engine;
mod logging;
mod oauth;
mod requirements;
#[cfg(target_os = "linux")]
mod profiles;
#[cfg(target_os = "linux")]
mod scene_templates;
#[cfg(target_os = "linux")]
mod favorites;
#[cfg(target_os = "linux")]
mod tts;
mod obs_import;
#[cfg(target_os = "linux")]
mod remote;
mod selftest;
mod twitch;
mod update;
mod youtube;
mod ui;

fn main() {
    // WebKit (fuentes de navegador) usa en este proceso su propio asignador, cuyo
    // hilo de limpieza suspende periódicamente todos los hilos (también los de
    // audio y composición) y gasta ~1,5 puntos de CPU con una página abierta. Con
    // el `malloc` del sistema (`Malloc=1`) no existe ese hilo. Sólo afecta a este
    // proceso (la página se ejecuta en el suyo).
    //
    // La variable tiene que estar en el entorno desde el principio: al abrir la
    // app la pone LaunchServices (`LSEnvironment` del Info.plist). Lanzada de otro
    // modo (`cargo run`, terminal), el proceso se reemplaza a sí mismo con ella
    // (`exec`, mismo PID): cambiar el entorno en marcha no es seguro, porque los
    // frameworks del sistema ya han creado hilos que podrían leerlo a la vez.
    // `joelive --sound N`: sólo avisa a la Joelive abierta (atajos del sistema).
    #[cfg(target_os = "linux")]
    if let Some(command) = remote::Command::from_args(&std::env::args().collect::<Vec<_>>()) {
        std::process::exit(remote::cli(command));
    }
    if cfg!(target_os = "macos") && std::env::var_os("Malloc").is_none() {
        relaunch_with_env("Malloc", "1");
    }
    logging::init();
    #[cfg(target_os = "macos")]
    log::info!(
        "Joelive {} ({}) · macOS {} · {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        platform::process::sysctl_string("kern.osproductversion").unwrap_or_default(),
        platform::process::sysctl_string("machdep.cpu.brand_string").unwrap_or_default(),
    );
    #[cfg(target_os = "linux")]
    log::info!("Joelive {} · Linux", env!("CARGO_PKG_VERSION"));
    let args: Vec<String> = std::env::args().collect();
    if flag(&args, update::FINISH_FLAG) {
        let code = update::finish(&args);
        logging::flush();
        std::process::exit(code);
    }
    if !requirements::check_at_launch() {
        logging::flush();
        std::process::exit(1);
    }
    if flag(&args, "--import-obs") {
        std::process::exit(obs_import::cli(&args));
    }
    if flag(&args, "--selftest") {
        // La prueba corre en un hilo; el principal atiende el run loop como en la app real
        // (AVFoundation lo necesita para entregar muestras).
        std::thread::spawn(move || std::process::exit(selftest::run(&args)));
        // Las fuentes de navegador necesitan NSApplication (sin icono en el Dock).
        #[cfg(target_os = "macos")]
        {
            if let Some(mtm) = objc2::MainThreadMarker::new() {
                let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Accessory);
            }
            objc2_core_foundation::CFRunLoop::run();
        }
        // Joelive: en Linux no hay run loop que atender; el hilo de la prueba sale con exit().
        #[cfg(target_os = "linux")]
        loop {
            std::thread::park();
        }
        #[allow(unreachable_code)]
        return;
    }
    ui::run();
}

/// ¿Está la opción `name` entre los argumentos?
fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// El valor de la opción `name` (el argumento que la sigue).
fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// Reemplaza el proceso por el mismo ejecutable, con los mismos argumentos y
/// `key=value` en el entorno. Sólo vuelve si no se pudo (y se sigue sin ella).
fn relaunch_with_env(key: &str, value: &str) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else { return };
    let mut args = std::env::args_os();
    let arg0 = args.next().unwrap_or_else(|| exe.clone().into_os_string());
    let error = std::process::Command::new(&exe).arg0(arg0).args(args).env(key, value).exec();
    eprintln!("[WARN] No se pudo relanzar con {key}={value}: {error}");
}
