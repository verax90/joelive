// SPDX-License-Identifier: GPL-3.0-only
// Joelive, based on Midulive by midudev. Additional terms: see NOTICE.md.
//! Capa de sistema de Joelive en Linux.
//!
//! Expone los mismos módulos y firmas que `crates/platform` (macOS) usa la app
//! fuera del motor, para que `src/` compile igual en los dos sistemas. Lo que
//! todavía no está hecho en Linux devuelve un valor neutro y lo dice en el log.

pub mod aac;
pub mod cg;
pub mod fs;
pub mod input;
pub mod iokit;
pub mod mem;
pub mod process;
