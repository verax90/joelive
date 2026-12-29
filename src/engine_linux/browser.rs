// SPDX-License-Identifier: GPL-3.0-only
//! Páginas web como fuente (alertas, marcadores, rótulos de StreamElements…).
//!
//! La página la pinta, fuera de pantalla, un proceso aparte con WebKitGTK
//! (`browser_helper.py`, por Python y GObject): así GTK tiene su propio hilo
//! principal y una página que se cuelga no se lleva el directo por delante.
//! Cada fotograma llega por un archivo en memoria y aquí queda en BGRA con el
//! alfa premultiplicado, como el resto de fuentes. El sonido de la página va a
//! una salida de audio propia y de ahí a la mezcla, sin pasar por los altavoces.

use super::audio::{AudioInput, Mixer};
use super::capture::Frame;
use crate::config::BrowserSource;
use parking_lot::Mutex;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const HELPER: &str = include_str!("browser_helper.py");
/// Entre dos arranques del proceso de la página si se cae; cada vez, el doble.
const RESTART_MIN: Duration = Duration::from_secs(2);
const RESTART_MAX: Duration = Duration::from_secs(60);
/// El proceso sale con esto si faltan Python, GTK o WebKitGTK.
const MISSING: i32 = 3;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Lo que comparten la página y su hilo.
#[derive(Default)]
struct Shared {
    latest: Mutex<Option<Frame>>,
    frames: AtomicU64,
    stopped: AtomicBool,
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
}

pub struct BrowserPage {
    /// Con qué se abrió: si cambia, se abre otra.
    pub source: BrowserSource,
    shared: Arc<Shared>,
    /// La salida de audio de la página y su entrada en la mezcla.
    sound: Option<PageSound>,
}

impl BrowserPage {
    /// `None` sin dirección. La página carga en segundo plano.
    /// Con `mixer`, lo que suene en la página entra en la mezcla.
    pub fn start(source: &BrowserSource, mixer: Option<&Mixer>) -> Option<Self> {
        let url = source.resolved_url()?;
        let shared = Arc::new(Shared::default());
        let sink = format!("joelive-web-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let sound = mixer.and_then(|mixer| PageSound::start(&sink, mixer));
        let sink = sound.is_some().then_some(sink);
        let (width, height) = (source.width.clamp(16, 3840) as usize, source.height.clamp(16, 2160) as usize);
        let (fps, css) = (source.fps.clamp(1, 60), source.css.clone());
        let theirs = shared.clone();
        let spawned = std::thread::Builder::new().name("joelive-web".into()).spawn(move || {
            let mut wait = RESTART_MIN;
            while !theirs.stopped.load(Ordering::Acquire) {
                let before = theirs.frames.load(Ordering::Relaxed);
                let code = run(&theirs, &url, (width, height), fps, &css, sink.as_deref());
                if theirs.stopped.load(Ordering::Acquire) {
                    return;
                }
                if code == Some(MISSING) {
                    log::error!("Sin páginas web: faltan python3-gi y gir1.2-webkit2-4.1 (sudo apt install python3-gi gir1.2-webkit2-4.1)");
                    return;
                }
                // Si llegó a pintar, la siguiente caída vuelve a contar desde el principio.
                wait = if theirs.frames.load(Ordering::Relaxed) > before { RESTART_MIN } else { (wait * 2).min(RESTART_MAX) };
                log::warn!("La página {url} se cerró ({code:?}): se reabre en {} s", wait.as_secs());
                let until = Instant::now() + wait;
                while Instant::now() < until && !theirs.stopped.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("No se pudo crear el hilo de la página web: {e}");
            return None;
        }
        let page = Self { source: source.clone(), shared, sound };
        page.apply_sound();
        Some(page)
    }

    /// Cambia el volumen o el silencio sin recargar la página.
    pub fn set_sound(&mut self, source: &BrowserSource) {
        (self.source.volume, self.source.muted) = (source.volume, source.muted);
        self.apply_sound();
    }

    fn apply_sound(&self) {
        if let Some(sound) = &self.sound {
            sound.input.set_volume(self.source.volume.min(100) as f32 / 100.0);
            sound.input.set_muted(self.source.muted);
        }
    }

    pub fn latest(&self) -> Option<Frame> {
        self.shared.latest.lock().clone()
    }

    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }

    /// Vuelve a cargar la página, sin la caché.
    pub fn reload(&self) {
        if let Some(stdin) = self.shared.stdin.lock().as_mut() {
            let _ = stdin.write_all(b"R\n").and_then(|()| stdin.flush());
        }
    }
}

impl Drop for BrowserPage {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        // Al cerrarle la entrada termina sola; por si está colgada, se la mata.
        self.shared.stdin.lock().take();
        if let Some(child) = self.shared.child.lock().as_mut() {
            let _ = child.kill();
        }
    }
}

/// La salida de audio de una página: lo que suena en ella entra en la mezcla y
/// no sale por los altavoces. La crea `pw-record` (viene con PipeWire), que
/// entrega por su salida lo que la página reproduce; existe mientras viva.
struct PageSound {
    child: Child,
    /// La mezcla solo guarda una referencia débil.
    input: Arc<AudioInput>,
}

impl PageSound {
    /// `name`: el `node.name` de la salida, al que la página apunta con `PULSE_SINK`.
    fn start(name: &str, mixer: &Mixer) -> Option<Self> {
        let properties =
            format!("{{ media.class=Audio/Sink node.name={name} node.description=\"Joelive (web)\" priority.session=0 }}");
        let child = Command::new("pw-record")
            .args(["-P", &properties, "--format", "f32", "--rate", "48000", "--channels", "2", "--latency", "20ms", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => {
                // Sin salida propia suena por los altavoces, como cualquier programa.
                log::warn!("La página web sonará por los altavoces: no se pudo lanzar pw-record ({e})");
                return None;
            }
        };
        let mut out = child.stdout.take()?;
        let input = Arc::new(AudioInput::default());
        mixer.add_input(&input);
        let theirs = input.clone();
        let spawned = std::thread::Builder::new().name("joelive-web-audio".into()).spawn(move || {
            const FRAME: usize = 8;
            let mut bytes = [0u8; 8192];
            let mut pending = 0;
            let mut pcm = Vec::new();
            // Termina cuando muere el proceso: al soltar la página o si PipeWire se va.
            while let Ok(read) = out.read(&mut bytes[pending..]) {
                if read == 0 {
                    break;
                }
                let have = pending + read;
                let whole = have - have % FRAME;
                pcm.clear();
                pcm.extend(bytes[..whole].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                theirs.push_interleaved(&pcm, 2, None);
                bytes.copy_within(whole..have, 0);
                pending = have - whole;
            }
        });
        if let Err(e) = spawned {
            log::error!("No se pudo crear el hilo del sonido de la página web: {e}");
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        Some(Self { child, input })
    }
}

impl Drop for PageSound {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Lanza el proceso de la página y recoge sus fotogramas hasta que termina.
/// Devuelve su código de salida.
fn run(shared: &Shared, url: &str, (width, height): (usize, usize), fps: u32, css: &str, sink: Option<&str>) -> Option<i32> {
    // En memoria (tmpfs): en un disco, treinta fotogramas por segundo lo tendrían escribiendo sin parar.
    let dir = [Some(PathBuf::from("/dev/shm")), std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("joelive-web-{}-{}.rgba", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path);
    let file = match file.and_then(|f| f.set_len((width * height * 4) as u64).map(|()| f)) {
        Ok(file) => file,
        Err(e) => {
            log::error!("No se pudo crear {}: {e}", path.display());
            return None;
        }
    };
    let mut command = Command::new("python3");
    command.args(["-I", "-c", HELPER, url, &width.to_string(), &height.to_string(), &fps.to_string()]).arg(&path).arg(css);
    if let Some(sink) = sink {
        command.env("PULSE_SINK", sink);
    }
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => {
            log::error!("No se pudo lanzar python3 para la página web: {e}");
            let _ = std::fs::remove_file(&path);
            return Some(MISSING);
        }
    };
    let stdout = child.stdout.take();
    *shared.stdin.lock() = child.stdin.take();
    *shared.child.lock() = Some(child);
    // Si la pararon mientras arrancaba, `drop` no llegó a ver el proceso.
    if shared.stopped.load(Ordering::Acquire) {
        shared.stdin.lock().take();
    }
    let mut rgba = vec![0u8; width * height * 4];
    // Los fotogramas ya vistos se reutilizan: reservar 8 MB treinta veces por segundo se nota.
    let mut spare: Vec<Arc<Vec<u8>>> = Vec::new();
    for line in stdout.into_iter().flat_map(|out| BufReader::new(out).lines()) {
        let Ok(line) = line else { break };
        if line == "O" {
            // Los dos lo tienen abierto: sin nombre, desaparece solo al cerrarse.
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if line != "F" || file.read_exact_at(&mut rgba, 0).is_err() {
            continue;
        }
        let free = spare.iter().position(|old| Arc::strong_count(old) == 1);
        let mut bgra = free.map(|i| spare.swap_remove(i)).unwrap_or_else(|| Arc::new(vec![0u8; rgba.len()]));
        match Arc::get_mut(&mut bgra) {
            Some(out) if out.len() == rgba.len() => premultiply_into(&rgba, out),
            _ => bgra = Arc::new(to_premultiplied_bgra(&rgba)),
        }
        let old = shared.latest.lock().replace(Frame { width, height, bgra });
        if let Some(old) = old
            && spare.len() < 4
        {
            spare.push(old.bgra);
        }
        shared.frames.fetch_add(1, Ordering::Relaxed);
        let mut stdin = shared.stdin.lock();
        let Some(pipe) = stdin.as_mut() else { break };
        if pipe.write_all(b"A\n").and_then(|()| pipe.flush()).is_err() {
            break;
        }
    }
    shared.stdin.lock().take();
    let child = shared.child.lock().take();
    let code = child.and_then(|mut child| {
        let _ = child.kill();
        child.wait().ok()?.code()
    });
    let _ = std::fs::remove_file(&path);
    code
}

/// De RGBA sin premultiplicar (GdkPixbuf) a BGRA premultiplicado.
pub(super) fn to_premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = vec![0u8; rgba.len()];
    premultiply_into(rgba, &mut bgra);
    bgra
}

fn premultiply_into(rgba: &[u8], bgra: &mut [u8]) {
    for (out, px) in bgra.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
        match px[3] {
            0 => out.fill(0),
            255 => out.copy_from_slice(&[px[2], px[1], px[0], 255]),
            a => {
                let mul = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
                out.copy_from_slice(&[mul(px[2]), mul(px[1]), mul(px[0]), a]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_channels_and_premultiplies() {
        let rgba = [10, 20, 30, 255, 200, 100, 50, 128, 9, 9, 9, 0];
        assert_eq!(to_premultiplied_bgra(&rgba), [30, 20, 10, 255, 25, 50, 100, 128, 0, 0, 0, 0]);
    }

    /// Una página local con un cuadro rojo sobre fondo transparente: llega con
    /// su tamaño, el rojo opaco y el resto sin nada. Necesita sesión gráfica.
    #[test]
    #[ignore = "abre WebKitGTK: necesita una sesión gráfica"]
    fn paints_a_local_page_with_transparency() {
        let dir = std::env::temp_dir().join(format!("joelive-web-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("p.html");
        std::fs::write(&page, "<body><div style='position:absolute;left:0;top:0;width:100px;height:100px;background:#f00'></div>").unwrap();
        let source = BrowserSource { url: page.to_string_lossy().into(), width: 320, height: 240, ..BrowserSource::default() };
        let web = BrowserPage::start(&source, None).unwrap();
        let limit = Instant::now() + Duration::from_secs(30);
        let red = |f: &Frame| f.bgra[..4] == [0, 0, 255, 255];
        while !web.latest().is_some_and(|f| red(&f)) {
            assert!(Instant::now() < limit, "sin imagen de la página");
            std::thread::sleep(Duration::from_millis(50));
        }
        let frame = web.latest().unwrap();
        assert_eq!((frame.width, frame.height), (320, 240));
        let far = (200 * 320 + 300) * 4;
        assert_eq!(frame.bgra[far..far + 4], [0, 0, 0, 0], "fondo transparente");
        drop(web);
        let _ = std::fs::remove_dir_all(dir);
    }
}
