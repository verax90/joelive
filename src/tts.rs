// SPDX-License-Identifier: GPL-3.0-only
//! Lector de chat: dice en voz alta lo que escribe la gente.
//!
//! La voz natural es Piper (github.com/rhasspy/piper): un programa y un modelo
//! de voz que se descargan una vez a este equipo y luego funcionan sin red.
//! Cada frase sale a un WAV que entra en la mezcla como un sonido de la
//! botonera. Sin Piper se usa la voz del escritorio (`spd-say`), que suena por
//! los altavoces.

use crate::config::{ChatReader, ReaderLanguage, ReaderVoice};
use crate::twitch::http;
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// El programa, igual para todas las voces.
const ENGINE_URL: &str = "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_x86_64.tar.gz";
const ENGINE_SHA256: &str = "a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992";
const ENGINE_BYTES: usize = 26_460_462;
const VOICES_URL: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/";
const VOICE_BYTES: usize = 63_201_294;
/// Megas que se bajan la primera vez (programa y una voz), para avisar.
pub const DOWNLOAD_MB: usize = (ENGINE_BYTES + VOICE_BYTES) / 1_000_000;

/// Frases esperando turno: si el chat va más rápido que la voz, las de más se saltan.
const MAX_PENDING: usize = 4;
/// Lo más largo que se lee de un mensaje.
const MAX_CHARS: usize = 200;

struct Voice {
    /// Ruta dentro de `VOICES_URL`, sin extensión.
    path: &'static str,
    sha256: &'static str,
    config_sha256: &'static str,
}

fn voice(language: ReaderLanguage) -> Voice {
    match language {
        ReaderLanguage::Spanish => Voice {
            path: "es/es_ES/davefx/medium/es_ES-davefx-medium",
            sha256: "6658b03b1a6c316ee4c265a9896abc1393353c2d9e1bca7d66c2c442e222a917",
            config_sha256: "0e0dda87c732f6f38771ff274a6380d9252f327dca77aa2963d5fbdf9ec54842",
        },
        ReaderLanguage::Catalan => Voice {
            path: "ca/ca_ES/upc_ona/medium/ca_ES-upc_ona-medium",
            sha256: "fdb652db8c11a4475527346cf3241cb064d1ba393cf370f3f2ec09a872d118fd",
            config_sha256: "7f76acc9c06f4eda9e6aef2997b75782d97855aab48d4b401eb956a6e655eddc",
        },
        ReaderLanguage::English => Voice {
            path: "en/en_US/lessac/medium/en_US-lessac-medium",
            sha256: "5efe09e69902187827af646e1a6e9d269dee769f9877d17b16b1b46eeaaf019f",
            config_sha256: "efe19c417bed055f2d69908248c6ba650fa135bc868b0e6abb3da181dab690a0",
        },
    }
}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("joelive/voz")
}

fn engine_path() -> PathBuf {
    data_dir().join("piper/piper")
}

fn model_path(language: ReaderLanguage) -> PathBuf {
    let name = voice(language).path.rsplit('/').next().unwrap_or_default();
    data_dir().join(format!("{name}.onnx"))
}

fn model_config_path(language: ReaderLanguage) -> PathBuf {
    let mut path = model_path(language).into_os_string();
    path.push(".json");
    path.into()
}

/// La voz natural de `language` está en este equipo.
pub fn installed(language: ReaderLanguage) -> bool {
    engine_path().is_file() && model_path(language).is_file() && model_config_path(language).is_file()
}

/// Hay voz del escritorio.
pub fn system_voice() -> bool {
    Path::new("/usr/bin/spd-say").exists()
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn fetch(url: &str, bytes: usize, sha: &str, progress: &mut dyn FnMut(usize)) -> Result<Vec<u8>> {
    let body = http::download_with_progress(url, bytes + 1024 * 1024, &mut |got, _| progress(got))?;
    if sha256(&body) != sha {
        bail!("{}", crate::i18n::tr("La descarga de la voz no es la esperada", "The voice download isn't the expected one"));
    }
    Ok(body)
}

/// Descarga lo que falte de la voz natural de `language`. `progress` va de 0 a 1.
pub fn install(language: ReaderLanguage, progress: &mut dyn FnMut(f32)) -> Result<()> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    let need_engine = !engine_path().is_file();
    let need_model = !model_path(language).is_file();
    let total = (if need_engine { ENGINE_BYTES } else { 0 } + if need_model { VOICE_BYTES } else { 0 }).max(1) as f32;
    let mut done = 0usize;
    if need_engine {
        let packed = fetch(ENGINE_URL, ENGINE_BYTES, ENGINE_SHA256, &mut |got| progress(got as f32 / total))?;
        done = ENGINE_BYTES;
        // A una carpeta aparte y de golpe a su sitio: a medias no vale.
        let tmp = dir.join("piper.nuevo");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        tar::Archive::new(flate2::read::GzDecoder::new(packed.as_slice())).unpack(&tmp).context("descomprimir Piper")?;
        let binary = tmp.join("piper/piper");
        if !binary.is_file() {
            bail!("Piper llegó sin su programa");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))?;
        }
        let _ = std::fs::remove_dir_all(dir.join("piper"));
        std::fs::rename(tmp.join("piper"), dir.join("piper"))?;
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let voice = voice(language);
    if !model_config_path(language).is_file() {
        let config = fetch(&format!("{VOICES_URL}{}.onnx.json", voice.path), 1024 * 1024, voice.config_sha256, &mut |_| {})?;
        std::fs::write(model_config_path(language), config)?;
    }
    if need_model {
        let model = fetch(&format!("{VOICES_URL}{}.onnx", voice.path), VOICE_BYTES, voice.sha256, &mut |got| {
            progress((done + got) as f32 / total)
        })?;
        let tmp = dir.join("voz.nueva");
        std::fs::write(&tmp, model)?;
        std::fs::rename(tmp, model_path(language))?;
    }
    progress(1.0);
    Ok(())
}

/// Lo que se dice de un mensaje, o `None` si no hay nada que leer (un comando,
/// sólo emotes…). `emotes`: los trozos de `text` (en bytes) que son imágenes.
pub fn phrase(name: &str, text: &str, emotes: &[Range<usize>], settings: &ChatReader) -> Option<String> {
    let mut spoken = String::new();
    let mut at = 0;
    for emote in emotes {
        if emote.start >= at && emote.end <= text.len() && text.is_char_boundary(emote.start) && text.is_char_boundary(emote.end) {
            spoken.push_str(&text[at..emote.start]);
            spoken.push(' ');
            at = emote.end;
        }
    }
    spoken.push_str(&text[at..]);
    if spoken.trim_start().starts_with('!') {
        return None;
    }
    let link = match settings.language {
        ReaderLanguage::Spanish => "enlace",
        ReaderLanguage::Catalan => "enllaç",
        ReaderLanguage::English => "link",
    };
    let words: Vec<String> = spoken
        .split_whitespace()
        .map(|word| {
            let lower = word.to_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
                link.to_string()
            } else {
                calm(word)
            }
        })
        .collect();
    let mut message: String = words.join(" ");
    if !message.chars().any(char::is_alphanumeric) {
        return None;
    }
    if message.chars().count() > MAX_CHARS {
        message = message.chars().take(MAX_CHARS).collect();
    }
    if !settings.names {
        return Some(message);
    }
    let says = match settings.language {
        ReaderLanguage::Spanish => "dice",
        ReaderLanguage::Catalan => "diu",
        ReaderLanguage::English => "says",
    };
    let name: String = name.chars().map(|c| if c == '_' { ' ' } else { c }).collect();
    Some(format!("{} {says}: {message}", name.trim()))
}

/// «holaaaaaaa» → «holaa»: una letra repetida muchas veces se queda en dos.
fn calm(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut last = None;
    let mut run = 0;
    for c in word.chars() {
        run = if Some(c) == last { run + 1 } else { 1 };
        last = Some(c);
        if run <= 2 {
            out.push(c);
        }
    }
    out
}

struct Job {
    text: String,
    voice: ReaderVoice,
    language: ReaderLanguage,
    volume: f32,
}

/// Reproduce un WAV recién hecho con ese volumen (0..1).
pub type Play = Box<dyn Fn(&Path, f32) -> Result<()> + Send>;

/// Cola de frases: se dicen de una en una, en su hilo.
pub struct Reader {
    jobs: mpsc::Sender<Job>,
    pending: Arc<AtomicUsize>,
}

impl Reader {
    pub fn new(play: Play) -> Result<Self> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let pending = Arc::new(AtomicUsize::new(0));
        let waiting = pending.clone();
        std::thread::Builder::new()
            .name("joelive-voz".into())
            .spawn(move || {
                for job in queue {
                    let natural = job.voice == ReaderVoice::Natural && installed(job.language);
                    let result = if natural { say_natural(&job, &play) } else { say_system(&job) };
                    if let Err(error) = result {
                        log::warn!("Lector de chat: {error:#}");
                    }
                    waiting.fetch_sub(1, Ordering::Relaxed);
                }
            })
            .context("hilo del lector de chat")?;
        Ok(Self { jobs, pending })
    }

    /// Pone `text` en la cola (si ya hay muchas esperando, se salta).
    pub fn say(&self, text: String, settings: &ChatReader) {
        if self.pending.load(Ordering::Relaxed) >= MAX_PENDING {
            return;
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
        let job = Job { text, voice: settings.voice, language: settings.language, volume: settings.volume.clamp(0.0, 1.0) };
        if self.jobs.send(job).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Hace el WAV de `text` con Piper.
pub fn synthesize(text: &str, language: ReaderLanguage, wav: &Path) -> Result<()> {
    let mut piper = std::process::Command::new(engine_path())
        .arg("--model")
        .arg(model_path(language))
        .arg("--output_file")
        .arg(wav)
        .arg("--quiet")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("arrancar Piper")?;
    if let Some(mut stdin) = piper.stdin.take() {
        // Una frase por línea: sin saltos dentro.
        let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        writeln!(stdin, "{line}")?;
    }
    if !piper.wait()?.success() {
        bail!("Piper no pudo decir la frase");
    }
    Ok(())
}

/// Cuánto dura un WAV sin comprimir, por su cabecera.
fn wav_duration(wav: &Path) -> Duration {
    let Ok(bytes) = std::fs::read(wav) else { return Duration::ZERO };
    if bytes.len() < 44 {
        return Duration::ZERO;
    }
    let per_second = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]).max(1);
    Duration::from_secs_f64((bytes.len() - 44) as f64 / f64::from(per_second))
}

fn say_natural(job: &Job, play: &Play) -> Result<()> {
    let wav = std::env::temp_dir().join(format!("joelive-voz-{}.wav", std::process::id()));
    synthesize(&job.text, job.language, &wav)?;
    let duration = wav_duration(&wav);
    play(&wav, job.volume)?;
    // Hasta que acabe: la siguiente frase reutiliza el archivo.
    std::thread::sleep(duration + Duration::from_millis(350));
    Ok(())
}

fn say_system(job: &Job) -> Result<()> {
    let language = match job.language {
        ReaderLanguage::Spanish => "es",
        ReaderLanguage::Catalan => "ca",
        ReaderLanguage::English => "en",
    };
    let volume = (job.volume * 200.0 - 100.0).round() as i32;
    let status = std::process::Command::new("spd-say")
        .args(["-w", "-l", language, "-i", &volume.to_string(), "--"])
        .arg(&job.text)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("spd-say")?;
    if !status.success() {
        bail!("spd-say no pudo decir la frase");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(names: bool) -> ChatReader {
        ChatReader { names, ..Default::default() }
    }

    #[test]
    fn says_who_writes_and_what() {
        assert_eq!(phrase("ana_90", "hola  a todos", &[], &settings(true)).as_deref(), Some("ana 90 dice: hola a todos"));
        assert_eq!(phrase("ana", "hola", &[], &settings(false)).as_deref(), Some("hola"));
        let english = ChatReader { language: ReaderLanguage::English, ..Default::default() };
        assert_eq!(phrase("ana", "look www.example.com", &[], &english).as_deref(), Some("ana says: look link"));
    }

    #[test]
    fn skips_what_is_not_worth_reading() {
        assert_eq!(phrase("ana", "!redes", &[], &settings(true)), None);
        assert_eq!(phrase("ana", "  ", &[], &settings(true)), None);
        assert_eq!(phrase("ana", "?? :)", &[], &settings(true)), None);
        // Sólo emotes.
        assert_eq!(phrase("ana", "Kappa Kappa", &[0..5, 6..11], &settings(true)), None);
    }

    #[test]
    fn leaves_out_emotes_links_and_shouting() {
        assert_eq!(phrase("ana", "jaja Kappa qué bueno", &[5..10], &settings(false)).as_deref(), Some("jaja qué bueno"));
        assert_eq!(phrase("ana", "mira https://example.com/a?b=1 ya", &[], &settings(false)).as_deref(), Some("mira enlace ya"));
        assert_eq!(phrase("ana", "holaaaaaaa!!!!!", &[], &settings(false)).as_deref(), Some("holaa!!"));
        let long = "a b ".repeat(200);
        assert_eq!(phrase("ana", &long, &[], &settings(false)).unwrap().chars().count(), MAX_CHARS);
        // Un trozo de emote que no cuadra con el texto no rompe nada.
        assert_eq!(phrase("ana", "añó", &[1..2, 40..50], &settings(false)).as_deref(), Some("añó"));
    }

    #[test]
    fn measures_a_wav_by_its_header() {
        let wav = std::env::temp_dir().join(format!("joelive-voz-prueba-{}.wav", std::process::id()));
        let mut bytes = vec![0u8; 44 + 44_100];
        bytes[28..32].copy_from_slice(&44_100u32.to_le_bytes());
        std::fs::write(&wav, bytes).unwrap();
        assert_eq!(wav_duration(&wav), Duration::from_secs(1));
        let _ = std::fs::remove_file(&wav);
        assert_eq!(wav_duration(Path::new("/no/existe.wav")), Duration::ZERO);
    }

    /// Con red y ~90 MB: `XDG_DATA_HOME=/tmp/x cargo test installs_and_speaks -- --ignored`.
    #[test]
    #[ignore]
    fn installs_and_speaks() {
        assert!(std::env::var_os("XDG_DATA_HOME").is_some(), "con XDG_DATA_HOME de pruebas");
        let mut last = 0.0;
        install(ReaderLanguage::Spanish, &mut |p| last = p).unwrap();
        assert_eq!(last, 1.0);
        assert!(installed(ReaderLanguage::Spanish));
        let wav = data_dir().join("prueba.wav");
        synthesize("ana dice: hola a todos", ReaderLanguage::Spanish, &wav).unwrap();
        assert!(wav_duration(&wav) > Duration::from_millis(500));
    }
}
