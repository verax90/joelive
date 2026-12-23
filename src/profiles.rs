//! Perfiles: cada uno guarda sus escenas, la calidad, el audio y la botonera.
//! Los destinos, las claves y las cuentas son de la app y no cambian con el
//! perfil, así que uno exportado nunca lleva claves.

use crate::config::{
    AudioSettings, Config, OutputSettings, Scene, Sound, SourceKind, TransitionSettings, VerticalSettings, VideoSettings,
};
use crate::i18n::tr;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub video: VideoSettings,
    pub vertical: VerticalSettings,
    pub transition: TransitionSettings,
    pub output: OutputSettings,
    pub audio: AudioSettings,
    pub scenes: Vec<Scene>,
    pub active_scene: u64,
    pub soundboard: Vec<Sound>,
}

impl Default for Profile {
    fn default() -> Self {
        Self::of(&Config::default())
    }
}

impl Profile {
    pub fn of(config: &Config) -> Self {
        Self {
            video: config.video.clone(),
            vertical: config.vertical.clone(),
            transition: config.transition,
            output: config.output.clone(),
            audio: config.audio.clone(),
            scenes: config.scenes.clone(),
            active_scene: config.active_scene,
            soundboard: config.soundboard.clone(),
        }
    }

    pub fn apply_to(self, config: &mut Config) {
        config.video = self.video;
        config.vertical = self.vertical;
        config.transition = self.transition;
        config.output = self.output;
        config.audio = self.audio;
        config.scenes = self.scenes;
        config.active_scene = self.active_scene;
        config.soundboard = self.soundboard;
    }

    /// Los archivos que usa: imágenes, vídeos y sonidos.
    fn paths_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let sources = self.scenes.iter_mut().flat_map(|scene| &mut scene.sources).filter_map(|source| match &mut source.kind {
            SourceKind::Image { path } | SourceKind::Video { path, .. } => Some(path),
            _ => None,
        });
        sources.chain(self.soundboard.iter_mut().map(|sound| &mut sound.path))
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    name: String,
    profile: Profile,
}

/// Carpeta de los perfiles guardados, junto a la configuración.
pub fn dir() -> PathBuf {
    Config::path().parent().map_or_else(|| PathBuf::from("profiles"), |dir| dir.join("profiles"))
}

/// Carpeta donde quedan los archivos de los perfiles importados.
pub fn media_dir() -> PathBuf {
    dir().join("media")
}

/// Nombre de archivo de un perfil: dos nombres que sólo cambian en mayúsculas
/// o signos son el mismo.
pub fn slug(name: &str) -> String {
    let slug: String =
        name.trim().chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { '-' }).collect();
    if slug.chars().all(|c| c == '-') { "perfil".into() } else { slug }
}

fn file(name: &str) -> PathBuf {
    dir().join(format!("{}.json", slug(name)))
}

/// El nombre de archivo de un perfil en la cuenta: el mismo en todos los equipos.
pub fn cloud_name(name: &str) -> String {
    format!("{}.joelive", slug(name))
}

/// El nombre, limpio, si vale y no está en `taken`.
pub fn check_name(name: &str, taken: &[String]) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!(tr("Ponle un nombre al perfil", "Give the profile a name"));
    }
    if name.chars().count() > 40 {
        bail!(tr("El nombre es demasiado largo", "The name is too long"));
    }
    if taken.iter().any(|other| slug(other) == slug(name)) {
        bail!(tr("Ya hay un perfil con ese nombre", "There's already a profile with that name"));
    }
    Ok(name.to_string())
}

/// Los perfiles guardados, por orden alfabético.
pub fn names() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| serde_json::from_slice::<Stored>(&std::fs::read(path).ok()?).ok())
        .map(|stored| stored.name)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

pub fn save(name: &str, profile: &Profile) -> Result<()> {
    let path = file(name);
    let failed = || trf!("No se pudo guardar el perfil «{name}»", "Couldn't save the profile “{name}”");
    std::fs::create_dir_all(dir()).with_context(failed)?;
    let data = serde_json::to_vec_pretty(&Stored { name: name.to_string(), profile: profile.clone() })?;
    // Entero o nada: un corte a medias no deja el perfil roto.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).with_context(failed)?;
    std::fs::rename(&tmp, &path).with_context(failed)
}

pub fn load(name: &str) -> Result<Profile> {
    let failed = || trf!("No se pudo abrir el perfil «{name}»", "Couldn't open the profile “{name}”");
    let stored: Stored = serde_json::from_slice(&std::fs::read(file(name)).with_context(failed)?).with_context(failed)?;
    Ok(stored.profile)
}

pub fn delete(name: &str) {
    if let Err(e) = std::fs::remove_file(file(name))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("No se pudo borrar el perfil «{name}»: {e}");
    }
}

const MAX_PROFILE_BYTES: u64 = 32 * 1024 * 1024;

/// Un solo archivo con el perfil y los archivos que usa, para llevarlo a otro equipo.
pub fn export(name: &str, profile: &Profile, dest: &Path) -> Result<()> {
    let failed = || trf!("No se pudo exportar a {}", "Couldn't export to {}", dest.display());
    let mut profile = profile.clone();
    let tmp = dest.with_extension("joelive.tmp");
    let write = |profile: &mut Profile| -> Result<()> {
        let packer = flate2::write::GzEncoder::new(std::fs::File::create(&tmp)?, flate2::Compression::fast());
        let mut archive = tar::Builder::new(packer);
        let mut packed: HashMap<String, String> = HashMap::new();
        for path in profile.paths_mut() {
            let entry = match packed.get(path.as_str()) {
                Some(entry) => entry.clone(),
                None => {
                    let source = Path::new(path.as_str());
                    // Lo que ya no está en el disco se queda con su ruta.
                    let Some(file_name) = source.file_name().filter(|_| source.is_file()) else { continue };
                    let entry = format!("media/{}-{}", packed.len() + 1, file_name.to_string_lossy());
                    archive.append_path_with_name(source, &entry)?;
                    packed.insert(path.clone(), entry.clone());
                    entry
                }
            };
            *path = entry;
        }
        let data = serde_json::to_vec_pretty(&Stored { name: name.to_string(), profile: profile.clone() })?;
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, "profile.json", data.as_slice())?;
        archive.into_inner()?.finish()?.sync_all()?;
        Ok(())
    };
    let result = write(&mut profile).and_then(|()| Ok(std::fs::rename(&tmp, dest)?));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(failed)
}

/// Lee un perfil exportado: su nombre y el perfil, con sus archivos ya en `media`.
pub fn import(source: &Path, media: &Path) -> Result<(String, Profile)> {
    let not_ours = || trf!("{} no es un perfil de Joelive", "{} isn't a Joelive profile", source.display());
    let into = media.join(chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string());
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(source).with_context(not_ours)?));
    let mut stored: Option<Stored> = None;
    let mut unpacked: HashMap<String, String> = HashMap::new();
    for entry in archive.entries().with_context(not_ours)? {
        let mut entry = entry.with_context(not_ours)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().with_context(not_ours)?.into_owned();
        if path == Path::new("profile.json") {
            if entry.size() > MAX_PROFILE_BYTES {
                bail!(not_ours());
            }
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut data).with_context(not_ours)?;
            stored = Some(serde_json::from_slice(&data).with_context(not_ours)?);
            continue;
        }
        // Sólo archivos sueltos de `media/`: nada sale de la carpeta del perfil.
        let mut parts = path.components();
        let (Some(Component::Normal(folder)), Some(Component::Normal(file_name)), None) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if folder != "media" {
            continue;
        }
        std::fs::create_dir_all(&into)?;
        let out = into.join(file_name);
        std::io::copy(&mut entry, &mut std::fs::File::create(&out)?)
            .with_context(|| trf!("No se pudo guardar {}", "Couldn't save {}", out.display()))?;
        unpacked.insert(path.to_string_lossy().into_owned(), out.to_string_lossy().into_owned());
    }
    let Some(Stored { name, mut profile }) = stored else { bail!(not_ours()) };
    for path in profile.paths_mut() {
        if let Some(local) = unpacked.get(path.as_str()) {
            *path = local.clone();
        }
    }
    Ok((name, profile))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Source;

    #[test]
    fn names_that_only_differ_in_case_or_signs_are_the_same() {
        assert_eq!(slug(" Música en directo "), "música-en-directo");
        assert_eq!(slug("¿?"), "perfil");
        let taken = vec!["Música".to_string()];
        assert!(check_name("música", &taken).is_err());
        assert!(check_name("  ", &taken).is_err());
        assert_eq!(check_name(" Código ", &taken).unwrap(), "Código");
    }

    #[test]
    fn an_exported_profile_carries_its_files_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("fondo.png");
        std::fs::write(&picture, b"imagen").unwrap();
        let sound = dir.path().join("aplausos.ogg");
        std::fs::write(&sound, b"sonido").unwrap();
        let mut profile = Profile::default();
        let image = |path: &Path| SourceKind::Image { path: path.to_string_lossy().into_owned() };
        profile.scenes[0].sources = vec![
            Source::new("Fondo", image(&picture), (1920, 1080)),
            Source::new("Otra vez", image(&picture), (1920, 1080)),
            Source::new("Perdida", image(&dir.path().join("no-existe.png")), (1920, 1080)),
        ];
        profile.soundboard = vec![Sound { id: 1, name: "Aplausos".into(), path: sound.to_string_lossy().into_owned(), volume: 0.5 }];
        profile.output.video_bitrate_kbps = 4321;
        let packed = dir.path().join("Música.joelive");
        export("Música", &profile, &packed).unwrap();

        // No lleva claves ni cuentas: sólo el perfil y sus archivos.
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&packed).unwrap()));
        let mut inside: Vec<String> =
            archive.entries().unwrap().map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned()).collect();
        inside.sort();
        assert_eq!(inside, ["media/1-fondo.png", "media/2-aplausos.ogg", "profile.json"]);

        std::fs::remove_file(&picture).unwrap();
        let media = dir.path().join("otro-equipo");
        let (name, got) = import(&packed, &media).unwrap();
        assert_eq!(name, "Música");
        assert_eq!(got.output.video_bitrate_kbps, 4321);
        let path_of = |ix: usize| match &got.scenes[0].sources[ix].kind {
            SourceKind::Image { path } => PathBuf::from(path),
            _ => unreachable!(),
        };
        assert!(path_of(0).starts_with(&media));
        assert_eq!(std::fs::read(path_of(0)).unwrap(), b"imagen");
        assert_eq!(path_of(0), path_of(1), "el mismo archivo va una sola vez");
        assert_eq!(path_of(2), dir.path().join("no-existe.png"), "lo que no estaba se queda con su ruta");
        assert_eq!(std::fs::read(&got.soundboard[0].path).unwrap(), b"sonido");
    }

    #[test]
    fn an_archive_cannot_write_outside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let packed = dir.path().join("malo.joelive");
        let mut archive =
            tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&packed).unwrap(), flate2::Compression::fast()));
        let mut add = |name: &str, data: &[u8]| {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            // Con `set_path` la librería rechaza `..`: se escribe el nombre a mano, como haría un archivo hostil.
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            archive.append(&header, data).unwrap();
        };
        add("media/../../fuera.txt", b"x");
        add("media/sub/dentro.txt", b"x");
        add("otra/cosa.txt", b"x");
        let json = serde_json::to_vec(&Stored { name: "Malo".into(), profile: Profile::default() }).unwrap();
        add("profile.json", &json);
        archive.into_inner().unwrap().finish().unwrap();

        let media = dir.path().join("a").join("b");
        assert_eq!(import(&packed, &media).unwrap().0, "Malo");
        assert!(!dir.path().join("fuera.txt").exists() && !dir.path().join("a").join("fuera.txt").exists());
        assert!(!media.exists(), "no se ha sacado ningún archivo");
        assert!(import(&dir.path().join("no-existe"), &media).is_err());
        std::fs::write(dir.path().join("texto.joelive"), b"hola").unwrap();
        assert!(import(&dir.path().join("texto.joelive"), &media).is_err());
    }
}
