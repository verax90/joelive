//! Integración con Twitch: inicio de sesión, clave de emisión, información del
//! canal (Helix) y chat (IRC).

pub mod api;
pub mod chat;
pub mod commands;
pub mod http;

/// Client ID de la aplicación registrada en <https://dev.twitch.tv/console/apps>
/// (tipo de cliente «Público», categoría «Broadcasting Suite»). No es secreto,
/// pero no va en el código: así una copia compilada por otros no se presenta en
/// Twitch como esta app. Se fija al compilar (`MIDULIVE_TWITCH_CLIENT_ID` en el
/// entorno o en `.env.local`, ver `build.rs`) o al ejecutar con esa variable.
pub fn client_id() -> Option<String> {
    // Los tests nunca hablan con Twitch.
    if cfg!(test) {
        return None;
    }
    // JOELIVE_TWITCH_CLIENT_ID primero; el nombre de Midulive también vale.
    std::env::var("JOELIVE_TWITCH_CLIENT_ID")
        .or_else(|_| std::env::var("MIDULIVE_TWITCH_CLIENT_ID"))
        .ok()
        .or_else(|| option_env!("MIDULIVE_TWITCH_CLIENT_ID").map(str::to_string))
        // O en un archivo junto a la configuración (~/.config/Joelive/twitch-client-id),
        // para abrir la app desde su icono sin variables de entorno.
        .or_else(|| std::fs::read_to_string(crate::config::Config::path().with_file_name("twitch-client-id")).ok())
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}
