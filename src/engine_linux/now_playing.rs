// SPDX-License-Identifier: GPL-3.0-only
//! «Ahora suena»: la canción que tiene puesta cualquier reproductor del
//! escritorio (Spotify, el navegador, VLC…), leída por MPRIS con `busctl`, que
//! viene con systemd. Sin cuentas ni servicios de fuera.

use parking_lot::Mutex;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use crate::config::Track;

const EVERY: Duration = Duration::from_secs(2);
const PREFIX: &str = "org.mpris.MediaPlayer2.";

/// Pregunta cada dos segundos mientras vive.
pub struct Watch {
    track: Arc<Mutex<Option<Track>>>,
    stop: Arc<AtomicBool>,
}

impl Watch {
    pub fn start() -> Self {
        let track = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (track.clone(), stop.clone());
        let spawned = std::thread::Builder::new().name("joelive-now-playing".into()).spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let now = playing();
                *shared.lock() = now;
                std::thread::park_timeout(EVERY);
            }
        });
        if let Err(e) = spawned {
            log::warn!("Ahora suena: {e}");
        }
        Self { track, stop }
    }

    pub fn latest(&self) -> Option<Track> {
        self.track.lock().clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn busctl(args: &[&str]) -> Option<serde_json::Value> {
    let out = Command::new("busctl").args(["--user", "--json=short", "--timeout=1"]).args(args).output().ok()?;
    out.status.success().then(|| serde_json::from_slice(&out.stdout).ok()).flatten()
}

/// Lo que suena en el primer reproductor que no está parado ni en pausa.
fn playing() -> Option<Track> {
    let names = busctl(&["call", "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames"])?;
    players(&names).into_iter().find_map(|name| {
        let all = busctl(&[
            "call",
            &name,
            "/org/mpris/MediaPlayer2",
            "org.freedesktop.DBus.Properties",
            "GetAll",
            "s",
            "org.mpris.MediaPlayer2.Player",
        ])?;
        track(&all)
    })
}

/// Los reproductores de la respuesta de `ListNames`. Las páginas web del propio
/// Joelive (WebKit) no cuentan: una alerta con sonido no es una canción.
fn players(names: &serde_json::Value) -> Vec<String> {
    let mut found: Vec<String> = names["data"][0]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str())
        .filter(|n| n.starts_with(PREFIX) && !n.to_ascii_lowercase().contains("webkit"))
        .map(str::to_string)
        .collect();
    found.sort();
    found
}

/// La canción de la respuesta de `GetAll`, si está sonando y tiene título.
fn track(all: &serde_json::Value) -> Option<Track> {
    let properties = &all["data"][0];
    if properties["PlaybackStatus"]["data"].as_str()? != "Playing" {
        return None;
    }
    let metadata = &properties["Metadata"]["data"];
    let title = metadata["xesam:title"]["data"].as_str()?.trim().to_string();
    let artists: Vec<&str> = metadata["xesam:artist"]["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str())
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    (!title.is_empty()).then(|| Track { title, artist: artists.join(", ") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_media_players_count_and_not_our_own_pages() {
        let names = json!({"type": "as", "data": [[
            "org.freedesktop.DBus", ":1.42", "org.mpris.MediaPlayer2.spotify",
            "org.mpris.MediaPlayer2.WebKitWebProcess.instance7", "org.mpris.MediaPlayer2.chromium.instance123"
        ]]});
        assert_eq!(players(&names), ["org.mpris.MediaPlayer2.chromium.instance123", "org.mpris.MediaPlayer2.spotify"]);
    }

    #[test]
    fn a_playing_song_gives_title_and_artists() {
        let all = |status: &str| {
            json!({"type": "a{sv}", "data": [{
                "PlaybackStatus": {"type": "s", "data": status},
                "Metadata": {"type": "a{sv}", "data": {
                    "xesam:title": {"type": "s", "data": " Entre dos aguas "},
                    "xesam:artist": {"type": "as", "data": ["Paco de Lucía", ""]},
                }},
            }]})
        };
        assert_eq!(track(&all("Playing")), Some(Track { title: "Entre dos aguas".into(), artist: "Paco de Lucía".into() }));
        assert_eq!(track(&all("Paused")), None);
        assert_eq!(track(&json!({"data": [{"PlaybackStatus": {"data": "Playing"}, "Metadata": {"data": {}}}]})), None);
    }
}
