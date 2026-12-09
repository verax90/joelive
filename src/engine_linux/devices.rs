//! Pantallas, ventanas, cámaras y micrófonos.
//!
//! En Linux la pantalla se elige en el diálogo del portal (fase 3) y cámaras y
//! micrófonos llegarán por PipeWire (fase 5). Hasta entonces, listas vacías.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub uuid: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub app: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShareableContent {
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,
}

/// En Linux no hay permiso previo: el portal pregunta al empezar a capturar.
pub fn screen_permission() -> bool {
    true
}

pub fn request_screen_permission() -> bool {
    true
}

/// En Wayland la pantalla o ventana concreta se elige en el diálogo del sistema
/// al empezar a capturar: hay una sola entrada, «Pantalla».
pub fn list_shareable() -> ShareableContent {
    let display = DisplayInfo { id: 0, uuid: String::new(), width: 1920, height: 1080 };
    ShareableContent { displays: vec![display], windows: Vec::new() }
}

pub fn display_names() -> HashMap<u32, String> {
    HashMap::from([(0, crate::i18n::tr("Pantalla (se elige al capturar)", "Screen (chosen when capturing)").to_string())])
}

pub fn main_display_id() -> u32 {
    0
}

pub fn list_cameras() -> Vec<DeviceInfo> {
    Vec::new()
}

pub fn list_microphones() -> Vec<DeviceInfo> {
    Vec::new()
}

pub fn default_microphone() -> Option<DeviceInfo> {
    None
}

pub fn name_from_unique_id(_id: &str) -> Option<String> {
    None
}
