//! Botonera: sonidos cortos que entran en la mezcla del directo y que también
//! se oyen por los altavoces.
//!
//! Cada archivo se descodifica una vez (GStreamer, a 48 kHz estéreo) y se
//! guarda en memoria. Al reproducirlo, un hilo lo entrega al mezclador a ritmo
//! real, en trozos de 10 ms, como si fuera un micrófono más. Si se captura el
//! audio del sistema, el sonido ya llega por ahí: entonces sólo suena por los
//! altavoces, para que no se oiga dos veces.

use super::audio::{AudioInput, Mixer};
use anyhow::{Context, Result, anyhow};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Muestras intercaladas a 48 kHz estéreo.
type Samples = Arc<Vec<f32>>;

/// Lo más largo que se acepta en la botonera (es para efectos, no canciones).
const MAX_SECONDS: usize = 120;
const RATE: usize = 48_000;
/// Trozo que se entrega al mezclador cada vez.
const CHUNK: Duration = Duration::from_millis(10);

#[derive(Default)]
pub struct Sounds {
    decoded: Mutex<HashMap<String, Samples>>,
    /// Sube al parar todo: los que suenan lo ven y se acaban.
    generation: Arc<AtomicU64>,
}

impl Sounds {
    /// Reproduce `path` con `volume` (0..1). `to_mix`: además de los altavoces,
    /// va a la mezcla del directo.
    pub fn play(&self, path: &str, volume: f32, mixer: &Arc<Mixer>, to_mix: bool) -> Result<()> {
        self.play_to(path, volume, mixer, to_mix, true)
    }

    /// Como `play`, para un archivo que cambia cada vez (la voz del lector de
    /// chat): no se guarda descodificado.
    pub fn play_fresh(&self, path: &str, volume: f32, mixer: &Arc<Mixer>, to_mix: bool) -> Result<()> {
        self.decoded.lock().remove(path);
        let played = self.play_to(path, volume, mixer, to_mix, true);
        self.decoded.lock().remove(path);
        played
    }

    /// Un aviso para quien emite: sólo por los altavoces, con el sonido de
    /// mensaje del escritorio (si no está instalado, en silencio).
    pub fn play_alert(&self, mixer: &Arc<Mixer>) {
        const FILE: &str = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
        if std::path::Path::new(FILE).exists()
            && let Err(error) = self.play_to(FILE, 0.8, mixer, false, true)
        {
            log::warn!("Sonido de aviso: {error:#}");
        }
    }

    /// Como `play`; `speakers: false` no lo saca por los altavoces (pruebas).
    fn play_to(&self, path: &str, volume: f32, mixer: &Arc<Mixer>, to_mix: bool, speakers: bool) -> Result<()> {
        let volume = volume.clamp(0.0, 1.0);
        let generation = self.generation.clone();
        let mine = generation.load(Ordering::Relaxed);
        let speakers = if speakers { Some(play_on_speakers(path, volume)?) } else { None };
        let samples = if to_mix { Some(self.decode(path)?) } else { None };
        let mixer = mixer.clone();
        std::thread::Builder::new()
            .name("joelive-sound".into())
            .spawn(move || {
                let stopped = || generation.load(Ordering::Relaxed) != mine;
                if let Some(samples) = samples {
                    let input = Arc::new(AudioInput::default());
                    input.set_volume(volume);
                    mixer.add_input(&input);
                    let per_chunk = RATE * CHUNK.as_millis() as usize / 1000 * 2;
                    let start = Instant::now();
                    for (i, chunk) in samples.chunks(per_chunk).enumerate() {
                        if stopped() {
                            break;
                        }
                        let due = start + CHUNK * i as u32;
                        if let Some(wait) = due.checked_duration_since(Instant::now()) {
                            std::thread::sleep(wait);
                        }
                        input.push_interleaved(chunk, 2, Some(due));
                    }
                    // Lo último que se entregó tiene que llegar a sonar antes de soltar la entrada.
                    std::thread::sleep(Duration::from_millis(200));
                }
                // Los altavoces: hasta que acabe o se pare todo.
                let Some(speakers) = speakers else { return };
                let bus = speakers.bus();
                while !stopped() {
                    let done = bus.as_ref().and_then(|b| b.timed_pop_filtered(gst::ClockTime::from_mseconds(50), &[gst::MessageType::Eos, gst::MessageType::Error]));
                    if done.is_some() {
                        break;
                    }
                }
                let _ = speakers.set_state(gst::State::Null);
            })
            .context("hilo de la botonera")?;
        Ok(())
    }

    /// Para todo lo que esté sonando.
    pub fn stop_all(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    fn decode(&self, path: &str) -> Result<Samples> {
        if let Some(samples) = self.decoded.lock().get(path) {
            return Ok(samples.clone());
        }
        let samples = Arc::new(decode(path)?);
        self.decoded.lock().insert(path.to_string(), samples.clone());
        Ok(samples)
    }
}

fn file_uri(path: &str) -> Result<String> {
    let uri = gst::glib::filename_to_uri(path, None).map_err(|e| anyhow!("ruta no válida {path}: {e}"))?;
    Ok(uri.to_string())
}

fn play_on_speakers(path: &str, volume: f32) -> Result<gst::Element> {
    let playbin = gst::ElementFactory::make("playbin").property("uri", file_uri(path)?).build().context("playbin")?;
    // Sin vídeo aunque el archivo lo traiga.
    if let Ok(fake) = gst::ElementFactory::make("fakesink").build() {
        playbin.set_property("video-sink", &fake);
    }
    playbin.set_property("volume", f64::from(volume));
    playbin.set_state(gst::State::Playing).context("reproducir el sonido")?;
    Ok(playbin)
}

/// El archivo entero a 48 kHz estéreo en f32 intercalado.
fn decode(path: &str) -> Result<Vec<f32>> {
    let description = "uridecodebin name=dec ! audioconvert ! audioresample ! \
        audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved ! appsink name=sink sync=false";
    let pipeline = gst::parse::launch(description)?.downcast::<gst::Pipeline>().map_err(|_| anyhow!("no es un pipeline"))?;
    let dec = pipeline.by_name("dec").context("dec")?;
    dec.set_property("uri", file_uri(path)?);
    let sink = pipeline.by_name("sink").context("sink")?.downcast::<gst_app::AppSink>().map_err(|_| anyhow!("appsink"))?;
    pipeline.set_state(gst::State::Playing)?;
    let mut out: Vec<f32> = Vec::new();
    let result = loop {
        match sink.try_pull_sample(gst::ClockTime::from_seconds(5)) {
            Some(sample) => {
                let Some(buffer) = sample.buffer() else { continue };
                let map = buffer.map_readable()?;
                out.extend(map.as_slice().chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                if out.len() > MAX_SECONDS * RATE * 2 {
                    break Err(anyhow!("dura más de {MAX_SECONDS} s"));
                }
            }
            None if sink.is_eos() => break Ok(()),
            None => {
                let error = pipeline.bus().and_then(|b| b.pop_filtered(&[gst::MessageType::Error]));
                break Err(match error.as_ref().map(|m| m.view()) {
                    Some(gst::MessageView::Error(e)) => anyhow!("{}", e.error()),
                    _ => anyhow!("no se pudo leer el audio"),
                });
            }
        }
    };
    let _ = pipeline.set_state(gst::State::Null);
    result.with_context(|| format!("no se pudo leer «{path}»"))?;
    if out.is_empty() {
        return Err(anyhow!("«{path}» no tiene audio"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un WAV de 2 s a 44,1 kHz mono: se descodifica a 48 kHz estéreo.
    #[test]
    fn the_default_alert_is_a_short_audible_wav() {
        gst::init().unwrap();
        let path = std::env::temp_dir().join(format!("joelive-chime-{}.wav", std::process::id()));
        std::fs::write(&path, chime_wav()).unwrap();
        let samples = decode(path.to_str().unwrap()).unwrap();
        std::fs::remove_file(&path).ok();
        let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs()));
        assert!((0.2..0.9).contains(&peak), "se oye sin saturar: {peak}");
        let secs = samples.len() as f32 / 2.0 / RATE as f32;
        assert!((1.0..1.6).contains(&secs), "dura {secs} s");
        // Acaba apagada: sin chasquido final.
        let tail = samples[samples.len() - 2000..].iter().fold(0f32, |peak, s| peak.max(s.abs()));
        assert!(tail < 0.01, "cola {tail}");
    }

    #[test]
    fn decodes_to_48k_stereo() {
        gst::init().unwrap();
        let dir = std::env::temp_dir().join(format!("joelive-sound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("beep.wav");
        let rate = 44_100u32;
        let frames: Vec<i16> = (0..rate * 2).map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16).collect();
        let data: Vec<u8> = frames.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(&data);
        std::fs::write(&path, wav).unwrap();
        let samples = decode(path.to_str().unwrap()).unwrap();
        // Entra en la mezcla del directo, y «parar todo» lo corta.
        let mixer = Mixer::start();
        let sounds = Sounds::default();
        sounds.play_to(path.to_str().unwrap(), 1.0, &mixer, true, false).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        let (left, right) = mixer.take_master_peak();
        assert!(left > 0.2 && right > 0.2, "suena en la mezcla: {left} {right}");
        sounds.stop_all();
        std::thread::sleep(Duration::from_millis(400));
        mixer.take_master_peak();
        std::thread::sleep(Duration::from_millis(100));
        let (left, _) = mixer.take_master_peak();
        assert!(left < 0.01, "parado: {left}");
        mixer.shutdown();
        let frames = samples.len() / 2;
        assert!((frames as i64 - 96_000).abs() < 400, "2 s a 48 kHz: {frames}");
        let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.3 && peak < 0.4, "suena: pico {peak}");
        assert!(decode("/no/existe.mp3").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// El sonido de alerta de Joelive: dos notas de campana. Se genera la primera
/// vez en la caché del usuario (reproducir pide un archivo).
/// Los sonidos de serie de la botonera (los mismos de stream.joedoe.dev/botonera,
/// grabados de su sintetizador): id, nombre en español y en inglés, y el OGG.
pub const BUILTIN: [(&str, &str, &str, &[u8]); 8] = [
    ("airhorn", "Bocina", "Air horn", include_bytes!("../../resources/sounds/airhorn.ogg")),
    ("rimshot", "Ba-dum-tss", "Ba-dum-tss", include_bytes!("../../resources/sounds/rimshot.ogg")),
    ("drumroll", "Redoble", "Drum roll", include_bytes!("../../resources/sounds/drumroll.ogg")),
    ("applause", "Aplausos", "Applause", include_bytes!("../../resources/sounds/applause.ogg")),
    ("coin", "Moneda", "Coin", include_bytes!("../../resources/sounds/coin.ogg")),
    ("error", "Error", "Wrong", include_bytes!("../../resources/sounds/error.ogg")),
    ("laser", "Láser", "Laser", include_bytes!("../../resources/sounds/laser.ogg")),
    ("siren", "Sirena", "Siren", include_bytes!("../../resources/sounds/siren.ogg")),
];

/// Deja los sonidos de serie en la carpeta de datos (la botonera reproduce
/// archivos) y devuelve la ruta de cada uno, en el orden de [`BUILTIN`].
pub fn builtin_files() -> Result<Vec<String>> {
    let dir = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("joelive/sounds");
    std::fs::create_dir_all(&dir)?;
    BUILTIN
        .iter()
        .map(|(id, _, _, ogg)| {
            let path = dir.join(format!("{id}.ogg"));
            if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(ogg.len() as u64) {
                std::fs::write(&path, ogg)?;
            }
            Ok(path.to_string_lossy().into_owned())
        })
        .collect()
}

pub fn default_alert() -> Result<String> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("joelive");
    let path = cache.join("alerta-v1.wav");
    if !path.exists() {
        std::fs::create_dir_all(&cache)?;
        std::fs::write(&path, chime_wav())?;
    }
    Ok(path.to_string_lossy().into_owned())
}

/// WAV estéreo de 16 bits con la campana: mi y si, cada nota con su armónico
/// y apagándose sola.
fn chime_wav() -> Vec<u8> {
    const NOTES: [(f32, f32); 2] = [(659.26, 0.0), (987.77, 0.16)];
    let frames = (RATE as f32 * 1.3) as usize;
    let mut pcm = Vec::with_capacity(frames * 4);
    for i in 0..frames {
        let t = i as f32 / RATE as f32;
        let mut v = 0.0;
        for (freq, start) in NOTES {
            let t = t - start;
            if t >= 0.0 {
                let attack = (t / 0.004).min(1.0);
                let phase = std::f32::consts::TAU * freq * t;
                v += attack * (-t * 4.5).exp() * (phase.sin() + 0.3 * (phase * 2.0).sin() + 0.12 * (phase * 3.0).sin());
            }
        }
        let sample = ((v * 0.33).clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&(RATE as u32).to_le_bytes());
    wav.extend_from_slice(&(RATE as u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(&pcm);
    wav
}
