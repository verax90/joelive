//! Ventana «Acerca de Joelive»: versión, copyright, licencia y enlaces.
//!
//! Son los avisos legales que pide la GPL-3.0 a una app con interfaz (sección 0,
//! «Appropriate Legal Notices»): el copyright, que no hay garantía, que se puede
//! redistribuir con esa licencia y cómo leerla. Aquí va también la atribución que
//! exigen los términos adicionales de `NOTICE.md` a quien parta de Midulive
//! (término 1: el aviso «Based on Midulive by midudev», literal) y el aviso de
//! versión modificada con su fecha que pide la sección 5(a) de la GPL.

use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// El proyecto original: su código, licencia y términos.
const REPO: &str = "https://github.com/midudev/midulive";
/// Atribución que exige el término 1 de `NOTICE.md`, sin traducir.
const ATTRIBUTION: &str = "Based on Midulive by midudev (https://github.com/midudev/midulive)";

pub fn open(window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    window.open_dialog(cx, |dialog, _, cx| dialog.w(px(460.)).child(body(cx)));
}

fn body(cx: &App) -> Div {
    let theme = cx.theme();
    let link = |id: &'static str, label: &'static str, url: String| {
        Button::new(id).xsmall().ghost().icon(IconName::ExternalLink).label(label).on_click(move |_, _, cx| cx.open_url(&url))
    };
    v_flex()
        .gap_3()
        .items_center()
        .text_center()
        .pb_2()
        .child(
            v_flex()
                .items_center()
                .child(div().text_lg().font_semibold().child("Joelive"))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(trf!("Versión {} para Linux", "Version {} for Linux", env!("CARGO_PKG_VERSION"))),
                ),
        )
        .child(div().text_sm().font_semibold().child(ATTRIBUTION))
        .child(div().text_sm().child("Copyright © 2026 Miguel Ángel Durán (midudev)"))
        .child(div().text_xs().text_color(theme.muted_foreground).child(tr(
            "Versión modificada (2026): adaptada a Linux por Jose Vera. No es la app oficial de Midulive ni cuenta con el respaldo de su autor.",
            "Modified version (2026): ported to Linux by Jose Vera. It is not the official Midulive app nor endorsed by its author.",
        )))
        .child(div().text_xs().text_color(theme.muted_foreground).child(tr(
            "Software libre: puedes redistribuirlo y modificarlo según la GNU General Public License versión 3, \
             con los términos adicionales de atribución y marca de NOTICE.md. Se ofrece SIN NINGUNA GARANTÍA.",
            "Free software: you can redistribute and modify it under the GNU General Public License version 3, \
             with the additional attribution and trademark terms in NOTICE.md. It comes with ABSOLUTELY NO WARRANTY.",
        )))
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .justify_center()
                .child(link("about-source", tr("Código de Midulive", "Midulive source code"), REPO.into()))
                .child(link("about-license", tr("Licencia", "License"), format!("{REPO}/blob/main/LICENSE")))
                .child(link("about-notice", tr("Términos adicionales", "Additional terms"), format!("{REPO}/blob/main/NOTICE.md")))
                .child(link(
                    "about-third-party",
                    tr("Licencias de terceros", "Third-party licenses"),
                    format!("{REPO}/blob/main/THIRD_PARTY_LICENSES.md"),
                )),
        )
}
