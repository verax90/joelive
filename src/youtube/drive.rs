//! La carpeta oculta de Joelive en el Google Drive de la cuenta conectada
//! (`appDataFolder`): ahí van los perfiles para tenerlos en otro equipo. La app
//! sólo ve sus propios archivos, no el resto del Drive.

use super::api::{Client, api_reason};
use crate::i18n::tr;
use crate::twitch::http::{self, Body, encode};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::json;

const FILES: &str = "https://www.googleapis.com/drive/v3/files";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3/files";
/// Lo mismo que admite un perfil exportado, con margen para sus vídeos.
pub const MAX_FILE: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct File {
    pub id: String,
    pub name: String,
    #[serde(default, rename = "modifiedTime")]
    pub modified: String,
}

/// La sesión es de antes de que Joelive pidiera el permiso de Drive.
pub fn needs_permission(error: &anyhow::Error) -> bool {
    matches!(api_reason(error), Some("insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT"))
        || format!("{error:#}").contains("insufficient authentication scopes")
}

/// Y esto, que la API de Drive no está activada en el proyecto de Google Cloud.
pub fn api_disabled(error: &anyhow::Error) -> bool {
    matches!(api_reason(error), Some("accessNotConfigured" | "SERVICE_DISABLED"))
}

impl Client {
    /// Los archivos de la carpeta de la app, el más reciente primero.
    pub fn drive_files(&self) -> Result<Vec<File>> {
        #[derive(Deserialize)]
        struct Page {
            #[serde(default)]
            files: Vec<File>,
        }
        let url = format!(
            "{FILES}?spaces=appDataFolder&pageSize=200&orderBy={}&fields={}",
            encode("modifiedTime desc"),
            encode("files(id,name,modifiedTime)")
        );
        let resp = self.authorized(&|token| http::request("GET", &url, &[("Authorization", &format!("Bearer {token}"))], Body::None))?;
        Ok(resp.json::<Page>()?.files)
    }

    /// Guarda `bytes` como `name`; si ya había uno con ese nombre, lo sustituye.
    pub fn drive_put(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let existing = self.drive_files()?.into_iter().find(|f| f.name == name);
        // Subida en dos pasos: Google da una dirección y ahí va el contenido.
        let (method, url, metadata) = match &existing {
            Some(file) => ("PATCH", format!("{UPLOAD}/{}?uploadType=resumable", encode(&file.id)), json!({})),
            None => ("POST", format!("{UPLOAD}?uploadType=resumable"), json!({ "name": name, "parents": ["appDataFolder"] })),
        };
        let started = self.authorized(&|token| {
            http::request(method, &url, &[("Authorization", &format!("Bearer {token}"))], Body::Json(&metadata))
        })?;
        let session = started.location.ok_or_else(|| anyhow!(tr("Google no dio dónde subir el archivo", "Google gave no place to upload the file")))?;
        if !session.starts_with("https://www.googleapis.com/") {
            bail!("{}", tr("Google dio una dirección de subida inesperada", "Google gave an unexpected upload address"));
        }
        self.authorized(&|token| {
            http::request("PUT", &session, &[("Authorization", &format!("Bearer {token}"))], Body::Bytes("application/gzip", bytes))
        })
        .context(tr("No se pudo subir el perfil", "Couldn't upload the profile"))?;
        Ok(())
    }

    pub fn drive_get(&self, id: &str) -> Result<Vec<u8>> {
        let url = format!("{FILES}/{}?alt=media", encode(id));
        let resp = self.authorized(&|token| {
            http::request_max("GET", &url, &[("Authorization", &format!("Bearer {token}"))], Body::None, MAX_FILE)
        })?;
        Ok(resp.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_files_is_read() {
        let page: serde_json::Value = serde_json::from_str(
            r#"{"files":[{"id":"1a","name":"Principal.joelive","modifiedTime":"2026-12-23T18:00:00.000Z"},{"id":"2b","name":"Charla.joelive"}]}"#,
        )
        .unwrap();
        let files: Vec<File> = serde_json::from_value(page["files"].clone()).unwrap();
        assert_eq!(files[0], File { id: "1a".into(), name: "Principal.joelive".into(), modified: "2026-12-23T18:00:00.000Z".into() });
        assert_eq!(files[1].modified, "");
    }
}
