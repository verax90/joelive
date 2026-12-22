//! Operaciones con archivos que en macOS usa el actualizador. En Linux las
//! versiones nuevas llegan con el paquete: nunca se reemplaza la app desde ella.

use std::io;
use std::path::Path;

pub fn swap(_a: &Path, _b: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

pub fn is_writable(_path: &Path) -> bool {
    false
}
