// SPDX-License-Identifier: GPL-3.0-only
//! Repeticiones: mientras se emite o se graba se guardan en memoria los últimos
//! segundos ya codificados. Al pedir una repetición se escriben en un MP4 (sin
//! volver a codificar) y las fuentes «Repetición» lo reproducen.

use super::capture::Frame;
use super::flv::{MediaPacket, PacketKind, StreamInfo};
use super::output::Headers;
use super::recorder;
use super::video::VideoPlayer;
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Menos que esto no da para una repetición.
const SHORTEST_MS: u32 = 1000;
const FADE: Duration = Duration::from_millis(200);

/// Los últimos segundos codificados. Empieza siempre en un keyframe.
#[derive(Default)]
pub struct ReplayBuffer {
    /// Las cabeceras que valen para el primer paquete.
    headers: Headers,
    packets: VecDeque<MediaPacket>,
}

/// Lo guardado al pedir la repetición.
pub struct Clip {
    pub headers: Headers,
    pub packets: Vec<MediaPacket>,
    /// Lo que sobra al principio (se empieza en un keyframe).
    pub skip: Duration,
    pub length_ms: u32,
}

fn is_keyframe(pkt: &MediaPacket) -> bool {
    pkt.kind == PacketKind::Video && pkt.keyframe && !pkt.header
}

impl ReplayBuffer {
    /// Añade un paquete y suelta lo que ya no cabe en `secs` (0: no guarda nada).
    pub fn push(&mut self, pkt: &MediaPacket, secs: u32) {
        // El audio de 44,1 kHz (otra pista) no se usa.
        if pkt.track != 0 || pkt.kind == PacketKind::Script {
            return;
        }
        if secs == 0 {
            self.packets = VecDeque::new();
            self.headers.update(pkt);
            return;
        }
        if self.packets.is_empty() && !is_keyframe(pkt) {
            self.headers.update(pkt);
            return;
        }
        self.packets.push_back(pkt.clone());
        if !is_keyframe(pkt) {
            return;
        }
        // Se suelta un GOP entero cuando con el siguiente ya basta.
        let oldest = pkt.ts_ms.saturating_sub(secs * 1000);
        while let Some(next) = self.packets.iter().skip(1).position(is_keyframe).map(|at| at + 1) {
            if self.packets[next].ts_ms > oldest {
                break;
            }
            for old in self.packets.drain(..next) {
                self.headers.update(&old);
            }
        }
    }

    /// Los últimos `secs` segundos, o lo que haya.
    pub fn clip(&self, secs: u32) -> Option<Clip> {
        let first = self.packets.front()?.ts_ms;
        let last = self.packets.iter().rev().find(|p| p.kind == PacketKind::Video && !p.header)?.ts_ms;
        let length = last.saturating_sub(first);
        if length < SHORTEST_MS {
            return None;
        }
        let skip = length.saturating_sub(secs * 1000);
        Some(Clip {
            headers: self.headers.clone(),
            packets: self.packets.iter().cloned().collect(),
            skip: Duration::from_millis(u64::from(skip)),
            length_ms: length - skip,
        })
    }
}

/// Una repetición en pantalla.
pub struct Replay {
    player: VideoPlayer,
    /// El MP4, si es de usar y tirar.
    temporary: Option<PathBuf>,
    shown: Option<Instant>,
}

impl Replay {
    /// Escribe el clip en `dir` (o en un temporal) y empieza a reproducirlo a
    /// `speed` (1 = normal). Tarda: no se llama desde la interfaz.
    pub fn open(clip: &Clip, info: &StreamInfo, dir: Option<&str>, speed: f64) -> Result<(Self, Option<PathBuf>)> {
        let path = match dir {
            Some(dir) => {
                std::fs::create_dir_all(dir).with_context(|| trf!("No se pudo crear la carpeta {dir}", "Could not create the folder {dir}"))?;
                recorder::unique_path(std::path::Path::new(dir), "mp4")
            }
            None => std::env::temp_dir().join(format!("joelive-replay-{}-{}.mp4", std::process::id(), crate::config::new_id())),
        };
        let temporary = dir.is_none().then(|| path.clone());
        let player = recorder::write_clip(&path, info, &clip.headers, &clip.packets)
            .and_then(|()| VideoPlayer::start_clip(&path.to_string_lossy(), clip.skip, speed));
        match player {
            Ok(player) => {
                let saved = temporary.is_none().then_some(path);
                Ok((Self { player, temporary, shown: None }, saved))
            }
            Err(e) => {
                if let Some(path) = &temporary {
                    let _ = std::fs::remove_file(path);
                }
                Err(e)
            }
        }
    }

    pub fn ended(&self) -> bool {
        self.player.ended()
    }

    /// El fotograma de ahora y su opacidad (entra con un fundido corto).
    pub fn frame(&mut self) -> Option<(Frame, f32)> {
        let frame = self.player.latest()?;
        let shown = *self.shown.get_or_insert_with(Instant::now);
        Some((frame, (shown.elapsed().as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0)))
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        if let Some(path) = &self.temporary {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: PacketKind, ts_ms: u32, keyframe: bool, header: bool, mark: u8) -> MediaPacket {
        MediaPacket { kind, ts_ms, data: vec![mark; 8].into(), keyframe, header, track: 0 }
    }

    /// 30 fps con un keyframe cada 2 s, y audio cada 20 ms.
    fn feed(buffer: &mut ReplayBuffer, from_ms: u32, to_ms: u32, secs: u32) {
        for ms in from_ms..to_ms {
            if ms % 2000 == 0 || (ms % 100 == 0 && ms % 2000 != 0) {
                buffer.push(&packet(PacketKind::Video, ms, ms % 2000 == 0, false, 1), secs);
            }
            if ms % 20 == 0 {
                buffer.push(&packet(PacketKind::Audio, ms, false, false, 2), secs);
            }
        }
    }

    #[test]
    fn keeps_the_last_seconds_from_a_keyframe() {
        let mut buffer = ReplayBuffer::default();
        assert!(buffer.clip(10).is_none());
        buffer.push(&packet(PacketKind::Video, 0, true, true, 9), 10);
        feed(&mut buffer, 0, 600, 10);
        assert!(buffer.clip(10).is_none(), "demasiado corta");
        feed(&mut buffer, 600, 5000, 10);
        let clip = buffer.clip(10).unwrap();
        assert_eq!((clip.skip, clip.length_ms), (Duration::ZERO, 4900), "lo que haya");
        feed(&mut buffer, 5000, 61_000, 10);
        let clip = buffer.clip(10).unwrap();
        assert!(is_keyframe(&clip.packets[0]));
        assert_eq!(clip.length_ms, 10_000);
        assert_eq!(clip.packets[0].ts_ms, 50_000);
        assert_eq!(clip.skip, Duration::from_millis(900));
        assert_eq!(clip.headers.video[0].data[0], 9);
        // Una cabecera nueva vale desde donde llegó, no para lo anterior.
        buffer.push(&packet(PacketKind::Video, 61_000, true, true, 7), 10);
        feed(&mut buffer, 61_000, 66_000, 10);
        assert_eq!(buffer.clip(10).unwrap().headers.video[0].data[0], 9);
        feed(&mut buffer, 66_000, 80_000, 10);
        assert_eq!(buffer.clip(10).unwrap().headers.video[0].data[0], 7);
        // Sin fuente «Repetición», no ocupa memoria.
        feed(&mut buffer, 80_000, 80_100, 0);
        assert!(buffer.clip(10).is_none() && buffer.packets.is_empty());
    }
}
