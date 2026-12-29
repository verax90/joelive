// SPDX-License-Identifier: GPL-3.0-only
//! «Mis favoritos» de la botonera: la lista de stream.joedoe.dev/botonera
//! (sonidos de myinstants). Son trozos de canciones, películas y juegos, así
//! que no viajan con Joelive: el que se elige se descarga a este equipo.

use crate::twitch::http::{self, Body};
use anyhow::{Context, Result, bail};
use serde::Deserialize;

const LIST: &str = "https://stream.joedoe.dev/botonera/favoritos.json";
/// De dónde se bajan los sonidos: fijo, la lista sólo trae nombres de archivo.
const MEDIA: &str = "https://www.myinstants.com/media/sounds/";
const MAX_SOUND: usize = 12 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Favorite {
    pub name: String,
    pub file: String,
    /// games, pcs, screen, music o memes.
    #[serde(default)]
    pub cat: String,
}

#[derive(Deserialize)]
struct List {
    sounds: Vec<Favorite>,
}

/// La lista (con `JOELIVE_FAVORITES` se lee de ese archivo, para pruebas).
pub fn list() -> Result<Vec<Favorite>> {
    let json = match std::env::var_os("JOELIVE_FAVORITES") {
        Some(path) => std::fs::read(path)?,
        None => {
            let response = http::request_max("GET", LIST, &[], Body::None, 1024 * 1024)?;
            if !response.ok() {
                bail!("stream.joedoe.dev respondió {}", response.status);
            }
            response.body
        }
    };
    parse(&json)
}

fn parse(json: &[u8]) -> Result<Vec<Favorite>> {
    let list: List = serde_json::from_slice(json).context("la lista de favoritos no se entiende")?;
    Ok(list.sounds.into_iter().filter(|f| safe_file(&f.file) && !f.name.trim().is_empty()).collect())
}

/// Un nombre de archivo de audio y nada más: ni carpetas ni otra dirección.
fn safe_file(file: &str) -> bool {
    let known = [".mp3", ".ogg", ".wav"].iter().any(|ext| file.to_ascii_lowercase().ends_with(ext));
    known && file.len() <= 200 && !file.starts_with('.') && file.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Dónde se guarda (o está ya) el sonido en este equipo.
pub fn local_path(favorite: &Favorite) -> std::path::PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("joelive/sounds/favoritos")
        .join(&favorite.file)
}

/// Lo descarga si no está ya y devuelve su ruta.
pub fn download(favorite: &Favorite) -> Result<String> {
    if !safe_file(&favorite.file) {
        bail!("nombre de archivo no válido");
    }
    let path = local_path(favorite);
    if !path.exists() {
        let bytes = http::download_with_progress(&format!("{MEDIA}{}", favorite.file), MAX_SOUND, &mut |_, _| {})?;
        if bytes.is_empty() {
            bail!("el sonido llegó vacío");
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, bytes)?;
    }
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Con red: `cargo test downloads_a_real_favorite -- --ignored` (con XDG_DATA_HOME de pruebas).
    #[test]
    #[ignore]
    fn downloads_a_real_favorite() {
        let favorite = Favorite { name: "°__°".into(), file: "deg-deg_4M6Cojn.mp3".into(), cat: "memes".into() };
        let path = download(&favorite).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        println!("{path} · {size} bytes");
        assert!(size > 10_000);
        assert_eq!(download(&favorite).unwrap(), path, "la segunda vez no baja nada");
    }

    #[test]
    fn only_plain_audio_file_names_are_accepted() {
        let json = br#"{"base":"https://example.com/","sounds":[
            {"name":"Bien","file":"deg-deg_4M6Cojn.mp3","cat":"memes"},
            {"name":"Carpeta","file":"../../etc/passwd.mp3","cat":"memes"},
            {"name":"Otra web","file":"https://example.com/a.mp3"},
            {"name":"No es audio","file":"script.sh"},
            {"name":" ","file":"sin-nombre.mp3"}
        ]}"#;
        let list = parse(json).unwrap();
        assert_eq!(list, [Favorite { name: "Bien".into(), file: "deg-deg_4M6Cojn.mp3".into(), cat: "memes".into() }]);
        assert!(local_path(&list[0]).ends_with("joelive/sounds/favoritos/deg-deg_4M6Cojn.mp3"));
    }
}
