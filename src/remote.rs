//! Órdenes a la Joelive abierta desde fuera: `joelive --sound 3` toca el tercer
//! sonido de la botonera y `joelive --stop-sounds` los para. Así los atajos de
//! teclado del sistema (que funcionan aunque la ventana no tenga el foco) pueden
//! lanzar sonidos en pleno directo.
//!
//! La app escucha en un socket Unix en `$XDG_RUNTIME_DIR` (sólo accesible para
//! el usuario); cada conexión manda una línea con la orden.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// El sonido N de la botonera (desde 1, en el orden de la botonera).
    Sound(usize),
    StopSounds,
    /// Los últimos segundos, en la fuente «Repetición».
    Replay,
}

impl Command {
    fn line(self) -> String {
        match self {
            Command::Sound(n) => format!("sound {n}"),
            Command::StopSounds => "stop-sounds".into(),
            Command::Replay => "replay".into(),
        }
    }

    fn parse(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace();
        match (words.next()?, words.next(), words.next()) {
            ("sound", Some(n), None) => n.parse().ok().filter(|n| *n >= 1).map(Command::Sound),
            ("stop-sounds", None, None) => Some(Command::StopSounds),
            ("replay", None, None) => Some(Command::Replay),
            _ => None,
        }
    }

    /// La orden de la línea de comandos, si la hay.
    pub fn from_args(args: &[String]) -> Option<Result<Self>> {
        let at = args.iter().position(|a| a == "--sound" || a == "--stop-sounds" || a == "--replay")?;
        Some(match args[at].as_str() {
            "--stop-sounds" => Ok(Command::StopSounds),
            "--replay" => Ok(Command::Replay),
            _ => match args.get(at + 1).and_then(|n| n.parse::<usize>().ok()).filter(|n| *n >= 1) {
                Some(n) => Ok(Command::Sound(n)),
                None => Err(anyhow::anyhow!("uso: joelive --sound N (N desde 1)")),
            },
        })
    }
}

pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("joelive.sock")
}

/// Manda la orden a la Joelive abierta.
pub fn send(path: &Path, command: Command) -> Result<()> {
    let mut stream = UnixStream::connect(path).context("Joelive no está abierta")?;
    writeln!(stream, "{}", command.line())?;
    Ok(())
}

/// `joelive --sound N`: devuelve el código de salida.
pub fn cli(command: Result<Command>) -> i32 {
    match command.and_then(|c| send(&socket_path(), c)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("joelive: {e:#}");
            1
        }
    }
}

/// Escucha órdenes en `path` y se las pasa a `on_command` (desde otro hilo).
/// Si ya hay otra Joelive escuchando, no se queda con el socket.
pub fn listen(path: &Path, on_command: impl Fn(Command) + Send + 'static) -> Result<()> {
    if UnixStream::connect(path).is_ok() {
        bail!("ya hay otra Joelive escuchando en {}", path.display());
    }
    // Un socket huérfano de una ejecución anterior.
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("no se pudo escuchar en {}", path.display()))?;
    std::thread::Builder::new().name("joelive-remote".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() {
                match Command::parse(&line) {
                    Some(command) => on_command(command),
                    None => log::warn!("Orden desconocida: {:?}", line.trim()),
                }
            }
        }
    })?;
    Ok(())
}

/// Atajos de teclado de GNOME (Ctrl+Alt+1…9 para los sonidos, Ctrl+Alt+0 para
/// pararlos) que llaman a `exe`. Se añaden a los personalizados del usuario sin
/// tocar los que ya tenga; volver a crearlos los actualiza.
pub mod gnome {
    use anyhow::{Context, Result, bail};
    use std::process::Command;

    const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
    const BASE: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings";

    /// (ruta, nombre, orden, atajo) de cada atajo.
    pub fn bindings(exe: &str) -> Vec<(String, String, String, String)> {
        let quoted = shell_quote(exe);
        let mut all: Vec<_> = (1..=9)
            .map(|n| {
                (
                    format!("{BASE}/joelive-sound-{n}/"),
                    format!("Joelive: sonido {n}"),
                    format!("{quoted} --sound {n}"),
                    format!("<Control><Alt>{n}"),
                )
            })
            .collect();
        all.push((
            format!("{BASE}/joelive-stop-sounds/"),
            "Joelive: parar los sonidos".into(),
            format!("{quoted} --stop-sounds"),
            "<Control><Alt>0".into(),
        ));
        all.push((
            format!("{BASE}/joelive-replay/"),
            "Joelive: repetición".into(),
            format!("{quoted} --replay"),
            "<Control><Alt>r".into(),
        ));
        all
    }

    fn shell_quote(s: &str) -> String {
        if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
            s.to_string()
        } else {
            format!("'{}'", s.replace('\'', r"'\''"))
        }
    }

    /// La lista de gsettings (`['/a/', '/b/']` o `@as []`) con `extra` añadidas
    /// (sin repetir).
    pub fn merged_list(current: &str, extra: &[String]) -> String {
        let mut paths: Vec<String> = current
            .trim()
            .trim_start_matches("@as")
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
            .map(|p| p.trim().trim_matches('\'').to_string())
            .filter(|p| !p.is_empty())
            .collect();
        for p in extra {
            if !paths.contains(p) {
                paths.push(p.clone());
            }
        }
        format!("[{}]", paths.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "))
    }

    fn gsettings(args: &[&str]) -> Result<String> {
        let out = Command::new("gsettings").args(args).output().context("gsettings no está disponible")?;
        if !out.status.success() {
            bail!("gsettings {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Crea (o actualiza) los atajos.
    pub fn install(exe: &str) -> Result<()> {
        let bindings = bindings(exe);
        for (path, name, command, binding) in &bindings {
            let schema = format!("{SCHEMA}.custom-keybinding:{path}");
            gsettings(&["set", &schema, "name", name])?;
            gsettings(&["set", &schema, "command", command])?;
            gsettings(&["set", &schema, "binding", binding])?;
        }
        let current = gsettings(&["get", SCHEMA, "custom-keybindings"])?;
        let paths: Vec<String> = bindings.into_iter().map(|b| b.0).collect();
        gsettings(&["set", SCHEMA, "custom-keybindings", &merged_list(&current, &paths)])?;
        Ok(())
    }

    /// El ejecutable para los atajos: el enlace de `scripts/install-linux.sh` si
    /// existe (sobrevive a recompilar en otra carpeta), si no, este mismo.
    pub fn executable() -> String {
        let installed = std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/bin/joelive"));
        match installed.filter(|p| p.exists()) {
            Some(p) => p.display().to_string(),
            None => std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "joelive".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_round_trip_and_reject_garbage() {
        for c in [Command::Sound(1), Command::Sound(12), Command::StopSounds, Command::Replay] {
            assert_eq!(Command::parse(&c.line()), Some(c));
        }
        for bad in ["", "sound", "sound 0", "sound x", "sound 1 2", "rm -rf"] {
            assert_eq!(Command::parse(bad), None, "{bad:?}");
        }
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(Command::from_args(&args("joelive --sound 3")).unwrap().unwrap(), Command::Sound(3));
        assert_eq!(Command::from_args(&args("joelive --stop-sounds")).unwrap().unwrap(), Command::StopSounds);
        assert!(Command::from_args(&args("joelive --sound")).unwrap().is_err());
        assert!(Command::from_args(&args("joelive")).is_none());
    }

    #[test]
    fn orders_reach_the_listener_and_a_second_one_steps_aside() {
        let dir = std::env::temp_dir().join(format!("joelive-remote-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("joelive.sock");
        // Un socket huérfano no estorba.
        std::fs::write(&path, b"").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        listen(&path, move |c| tx.send(c).unwrap()).unwrap();
        send(&path, Command::Sound(2)).unwrap();
        send(&path, Command::StopSounds).unwrap();
        let got = |rx: &std::sync::mpsc::Receiver<Command>| rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(got(&rx), Command::Sound(2));
        assert_eq!(got(&rx), Command::StopSounds);
        assert!(listen(&path, |_| {}).is_err(), "la segunda se aparta");
        assert!(send(&dir.join("nada.sock"), Command::StopSounds).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gnome_list_keeps_the_users_shortcuts() {
        let ours = vec!["/x/joelive-sound-1/".to_string()];
        assert_eq!(gnome::merged_list("@as []\n", &ours), "['/x/joelive-sound-1/']");
        assert_eq!(gnome::merged_list("['/x/autoclick/']\n", &ours), "['/x/autoclick/', '/x/joelive-sound-1/']");
        // Volver a instalar no duplica.
        assert_eq!(gnome::merged_list("['/x/autoclick/', '/x/joelive-sound-1/']", &ours), "['/x/autoclick/', '/x/joelive-sound-1/']");
        let b = gnome::bindings("/home/a b/joelive");
        assert_eq!(b.len(), 11);
        assert_eq!(b[2].2, "'/home/a b/joelive' --sound 3");
        assert_eq!(b[2].3, "<Control><Alt>3");
        assert_eq!(b[9].3, "<Control><Alt>0");
        assert_eq!((b[10].2.as_str(), b[10].3.as_str()), ("'/home/a b/joelive' --replay", "<Control><Alt>r"));
    }
}
