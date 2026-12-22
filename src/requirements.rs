//! Versión mínima de macOS.
//!
//! El mínimo real está en `MidulivePlatformMinimum` del Info.plist y lo comprueba
//! la propia app al arrancar. `LSMinimumSystemVersion` se queda en 14.0 a
//! propósito: el actualizador de Midulive 0.4.0 no mira el mínimo de la versión
//! que instala, y en macOS 14 dejaría una app que el sistema no abre ni explica.
//! Así se abre lo justo para contarlo y ofrecer la última versión compatible.

use crate::i18n::tr;
use std::process::Command;

/// Clave del Info.plist con la versión mínima (también la lee el actualizador).
pub const MINIMUM_KEY: &str = "MidulivePlatformMinimum";
/// La misma versión, para la comprobación al arrancar.
const MINIMUM: &str = "15.0";
/// Última versión que funciona en macOS 14.
const LAST_FOR_OLDER: &str = "https://github.com/midudev/midulive/releases/tag/v0.4.0";

fn parse(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.').map(|n| n.parse::<u32>().ok());
    Some((parts.next()??, parts.next().unwrap_or(Some(0))?))
}

fn at_least(system: &str, minimum: &str) -> bool {
    // Si no se puede leer alguna de las dos, no se bloquea.
    parse(system).zip(parse(minimum)).is_none_or(|(system, minimum)| system >= minimum)
}

/// ¿Cumple este Mac la versión `minimum` de macOS?
pub fn supports(minimum: &str) -> bool {
    at_least(&platform::process::sysctl_string("kern.osproductversion").unwrap_or_default(), minimum)
}

/// `false` si este macOS es demasiado antiguo, tras avisar y ofrecer la descarga
/// de la última versión compatible.
pub fn check_at_launch() -> bool {
    if cfg!(target_os = "linux") || supports(MINIMUM) {
        return true;
    }
    log::error!("Midulive {} necesita macOS {MINIMUM} o posterior", env!("CARGO_PKG_VERSION"));
    // Aún no se ha leído la configuración: se avisa en el idioma del sistema.
    crate::i18n::apply(crate::i18n::Language::System);
    let text = tr(
        "Esta versión de Midulive necesita macOS 15 (Sequoia) o posterior. En este Mac puedes seguir usando Midulive 0.4.0.",
        "This version of Midulive requires macOS 15 (Sequoia) or later. You can keep using Midulive 0.4.0 on this Mac.",
    );
    let (quit, download) = (tr("Salir", "Quit"), tr("Descargar la 0.4.0", "Download 0.4.0"));
    let script = format!(
        "display dialog \"{text}\" with title \"Midulive\" buttons {{\"{quit}\", \"{download}\"}} default button 2 with icon caution"
    );
    let answer = Command::new("/usr/bin/osascript").args(["-e", &script]).output();
    if answer.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(download)) {
        let _ = Command::new("/usr/bin/open").arg(LAST_FOR_OLDER).status();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_macos_versions() {
        assert!(!at_least("14.8.3", "15.0"));
        assert!(at_least("15.0", "15.0") && at_least("15.8.3", "15.0") && at_least("27.2.1", "15"));
        assert!(!at_least("15.1", "15.2"));
        assert!(at_least("", "15.0") && at_least("15.0", ""), "sin datos no se bloquea");
        assert!(supports(MINIMUM));
    }

    #[test]
    fn info_plist_declares_the_same_minimum() {
        let plist = include_str!("../resources/Info.plist");
        let value = plist.split(&format!("<key>{MINIMUM_KEY}</key>")).nth(1).and_then(|rest| rest.split("<string>").nth(1));
        assert_eq!(value.and_then(|v| v.split('<').next()), Some(MINIMUM));
    }
}
