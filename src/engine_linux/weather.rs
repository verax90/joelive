// SPDX-License-Identifier: GPL-3.0-only
//! «El tiempo»: temperatura y cielo de un lugar, de Open-Meteo (open-meteo.com),
//! que no pide cuenta ni clave. Sólo se le manda el nombre del lugar.

use crate::i18n::tr;
use crate::twitch::http::{self, Body};
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use crate::config::Track;

/// Cada cuánto se vuelve a preguntar: el tiempo no cambia más deprisa.
const EVERY: Duration = Duration::from_secs(10 * 60);
/// Tras un fallo (sin red, lugar que no existe) se reintenta antes.
const RETRY: Duration = Duration::from_secs(60);
const MAX_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Place {
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize)]
struct Places {
    #[serde(default)]
    results: Vec<Place>,
}

#[derive(Deserialize)]
struct Current {
    temperature_2m: f64,
    weather_code: u32,
}

#[derive(Deserialize)]
struct Forecast {
    current: Current,
}

/// Pregunta por un lugar mientras vive.
pub struct Watch {
    report: Arc<Mutex<Option<Track>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::Thread>,
}

impl Watch {
    pub fn start(place: &str) -> Self {
        let report = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped, place) = (report.clone(), stop.clone(), place.to_string());
        let spawned = std::thread::Builder::new().name("joelive-weather".into()).spawn(move || {
            let mut found: Option<Place> = None;
            while !stopped.load(Ordering::Acquire) {
                // Con el nombre tal como se escribió: Open-Meteo a veces lo devuelve sin acentos.
                let fresh = locate(&place, &mut found).and_then(|spot| Ok(lines(place.trim(), &current(spot)?)));
                let wait = match fresh {
                    Ok(track) => {
                        *shared.lock() = Some(track);
                        EVERY
                    }
                    Err(error) => {
                        log::warn!("El tiempo en «{place}»: {error:#}");
                        RETRY
                    }
                };
                std::thread::park_timeout(wait);
            }
        });
        let thread = match spawned {
            Ok(handle) => Some(handle.thread().clone()),
            Err(e) => {
                log::warn!("El tiempo: {e}");
                None
            }
        };
        Self { report, stop, thread }
    }

    pub fn latest(&self) -> Option<Track> {
        self.report.lock().clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }
}

fn get<T: serde::de::DeserializeOwned>(url: &str) -> Result<T> {
    let response = http::request_max("GET", url, &[], Body::None, MAX_BYTES)?;
    if !response.ok() {
        bail!("Open-Meteo respondió {}", response.status);
    }
    response.json()
}

/// Dónde está `name`; se busca una vez y se recuerda en `found`.
fn locate<'a>(name: &str, found: &'a mut Option<Place>) -> Result<&'a Place> {
    if found.is_none() {
        let url = format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language={}&format=json",
            http::encode(name),
            tr("es", "en")
        );
        let places: Places = get(&url)?;
        *found = Some(places.results.into_iter().next().context("no se encuentra ese lugar")?);
    }
    found.as_ref().context("sin lugar")
}

fn current(place: &Place) -> Result<Current> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.3}&longitude={:.3}&current=temperature_2m,weather_code",
        place.latitude, place.longitude
    );
    Ok(get::<Forecast>(&url)?.current)
}

/// Las dos líneas del rótulo: «12 °C · Nublado» y el lugar.
fn lines(place: &str, now: &Current) -> Track {
    Track { title: format!("{:.0} °C · {}", now.temperature_2m.round() + 0.0, sky(now.weather_code)), artist: place.to_string() }
}

/// El cielo según el código de la OMM que da Open-Meteo.
fn sky(code: u32) -> &'static str {
    match code {
        0 => tr("Despejado", "Clear"),
        1 => tr("Poco nuboso", "Mostly clear"),
        2 => tr("Intervalos de nubes", "Partly cloudy"),
        3 => tr("Nublado", "Overcast"),
        45 | 48 => tr("Niebla", "Fog"),
        51..=57 => tr("Llovizna", "Drizzle"),
        61..=67 => tr("Lluvia", "Rain"),
        71..=77 => tr("Nieve", "Snow"),
        80..=82 => tr("Chubascos", "Showers"),
        85 | 86 => tr("Chubascos de nieve", "Snow showers"),
        95..=99 => tr("Tormenta", "Thunderstorm"),
        _ => tr("Variable", "Changeable"),
    }
}

/// Lo que se enseña sin datos y sin directo, para colocarlo.
pub fn sample(place: &str) -> Track {
    let place = if place.trim().is_empty() { tr("Tu ciudad", "Your city") } else { place.trim() };
    lines(place, &Current { temperature_2m: 18.0, weather_code: 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answers() {
        let places: Places =
            serde_json::from_str(r#"{"results":[{"id":1,"name":"Sant Sadurní d'Anoia","latitude":41.42559,"longitude":1.78519,"country":"España"}]}"#).unwrap();
        assert!((places.results[0].latitude - 41.42559).abs() < 1e-6);
        let none: Places = serde_json::from_str(r#"{"generationtime_ms":0.5}"#).unwrap();
        assert!(none.results.is_empty());
        let forecast: Forecast =
            serde_json::from_str(r#"{"latitude":41.4,"current_units":{"temperature_2m":"°C"},"current":{"time":"2026-12-29T16:00","interval":900,"temperature_2m":11.6,"weather_code":3}}"#)
                .unwrap();
        assert_eq!(forecast.current.weather_code, 3);
    }

    #[test]
    fn writes_the_two_lines() {
        let line = |temperature_2m, weather_code| lines("Vilafranca", &Current { temperature_2m, weather_code }).title;
        assert!(line(11.6, 3).starts_with("12 °C · "));
        // Sin «-0».
        assert!(line(-0.4, 0).starts_with("0 °C · "));
        assert!(line(-3.5, 71).starts_with("-4 °C · "));
        assert_eq!(sample("  ").title, sample("x").title);
        assert_eq!(sample(" Gelida ").artist, "Gelida");
    }

    /// Con red: `cargo test asks_open_meteo -- --ignored`.
    #[test]
    #[ignore]
    fn asks_open_meteo() {
        let mut found = None;
        let place = locate("Sant Sadurní d'Anoia", &mut found).unwrap().clone();
        assert!((place.latitude - 41.4).abs() < 0.2, "{place:?}");
        let now = current(&place).unwrap();
        assert!((-30.0..50.0).contains(&now.temperature_2m));
        assert!(locate("zzzzqqqqxxxx", &mut None).is_err());
    }
}
