// SPDX-License-Identifier: GPL-3.0-only
//! Selector «Mis favoritos» de la botonera: busca en la lista, descarga el
//! sonido elegido a este equipo y lo añade como botón.

use super::main_view::MainView;
use crate::favorites::{self, Favorite};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashSet;

const CATEGORIES: [&str; 5] = ["games", "pcs", "screen", "music", "memes"];

fn category_label(cat: &str) -> &'static str {
    match cat {
        "games" => tr("Juegos", "Games"),
        "pcs" => tr("Ordenadores", "Computers"),
        "screen" => tr("Series y pelis", "TV and films"),
        "music" => tr("Música", "Music"),
        _ => tr("Memes y efectos", "Memes and effects"),
    }
}

enum List {
    Loading,
    Failed(String),
    Ready(Vec<Favorite>),
}

pub struct FavoritesPanel {
    main: Entity<MainView>,
    query: Entity<InputState>,
    list: List,
    category: Option<&'static str>,
    /// Los que se están descargando (por nombre de archivo).
    busy: HashSet<String>,
    /// El último que no se pudo bajar y por qué.
    failed: Option<(String, String)>,
    _subs: Vec<Subscription>,
}

pub fn open(main: Entity<MainView>, window: &mut Window, cx: &mut App) {
    open_with(main, "", window, cx);
}

/// Con la búsqueda ya escrita.
pub fn open_with(main: Entity<MainView>, search: &str, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let panel = cx.new(|cx| {
        let query = cx.new(|cx| InputState::new(window, cx).default_value(search.to_string()).placeholder(tr("Buscar en mis favoritos", "Search my favourites")));
        let subs = vec![
            cx.subscribe(&query, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Al añadirse uno cambia la botonera: el suyo pasa a «Añadido».
            cx.observe(&main, |_, _, cx| cx.notify()),
        ];
        let load = cx.background_spawn(async { favorites::list().map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |this: &mut FavoritesPanel, cx| {
                this.list = match loaded {
                    Ok(list) => List::Ready(list),
                    Err(error) => List::Failed(error),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        FavoritesPanel { main, query, list: List::Loading, category: None, busy: HashSet::new(), failed: None, _subs: subs }
    });
    let query = panel.read(cx).query.clone();
    let body = cx.new(|_| super::measured::Measured::new(panel.clone()));
    window.open_dialog(cx, move |dialog, window, cx| {
        let height = (super::main_view::content_size(window).height - px(260.)).max(px(180.)).min(px(520.));
        dialog
            .title(tr("Mis favoritos", "My favourites"))
            .w(px(600.))
            .child(
                v_flex()
                    .gap_3()
                    .child(Input::new(&query))
                    // El hueco es para la barra de desplazamiento, que flota encima.
                    .child(div().h(height).pr(px(14.)).overflow_y_scrollbar().child(super::measured::Measured::element(&body, cx))),
            )
    });
}

impl FavoritesPanel {
    fn add(&mut self, favorite: Favorite, cx: &mut Context<Self>) {
        if !self.busy.insert(favorite.file.clone()) {
            return;
        }
        self.failed = None;
        cx.notify();
        let wanted = favorite.clone();
        let fetch = cx.background_spawn(async move { favorites::download(&wanted).map_err(|e| format!("{e:#}")) });
        cx.spawn(async move |this, cx| {
            let fetched = fetch.await;
            this.update(cx, |this: &mut FavoritesPanel, cx| {
                this.busy.remove(&favorite.file);
                match fetched {
                    Ok(path) => this.main.update(cx, |m, cx| m.add_sound_file(favorite.name.clone(), path, cx)),
                    Err(error) => this.failed = Some((favorite.name.clone(), error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Las etiquetas de categoría.
    fn chips(&self, cx: &mut Context<Self>) -> Div {
        let chip = |id: &'static str, label: &'static str, value: Option<&'static str>, this: &Self, cx: &mut Context<Self>| {
            Button::new(id).xsmall().ghost().label(label).selected(this.category == value).on_click(cx.listener(move |this, _, _, cx| {
                this.category = value;
                cx.notify();
            }))
        };
        let all = chip("fav-all", tr("Todos", "All"), None, self, cx);
        CATEGORIES.iter().fold(h_flex().gap_1().flex_wrap().child(all), |row, cat| row.child(chip(cat, category_label(cat), Some(cat), self, cx)))
    }
}

impl Render for FavoritesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        let theme = cx.theme().clone();
        let note = |text: String| div().py_6().text_sm().text_center().text_color(theme.muted_foreground).child(text);
        let favorites = match &self.list {
            List::Loading => return v_flex().child(self.chips(cx)).child(note(tr("Cargando la lista…", "Loading the list…").into())),
            List::Failed(error) => {
                let text = trf!("No se pudo cargar la lista: {error}", "Couldn't load the list: {error}");
                return v_flex().child(self.chips(cx)).child(note(text));
            }
            List::Ready(list) => list,
        };
        let query = self.query.read(cx).value().trim().to_lowercase();
        let added: HashSet<String> = self.main.read(cx).config.soundboard.iter().map(|s| s.path.clone()).collect();
        let shown: Vec<Favorite> = favorites
            .iter()
            .filter(|f| self.category.is_none_or(|cat| f.cat == cat) && (query.is_empty() || f.name.to_lowercase().contains(&query)))
            .cloned()
            .collect();
        let rows = shown.into_iter().enumerate().map(|(ix, favorite)| {
            let is_added = added.contains(&favorites::local_path(&favorite).to_string_lossy().into_owned());
            let busy = self.busy.contains(&favorite.file);
            let label = match (is_added, busy) {
                (true, _) => tr("Añadido", "Added"),
                (_, true) => tr("Bajando…", "Downloading…"),
                _ => tr("Añadir", "Add"),
            };
            let wanted = favorite.clone();
            h_flex()
                .gap_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex_1().min_w_0().text_sm().truncate().child(favorite.name.clone()))
                .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(category_label(&favorite.cat)))
                .child(
                    Button::new(("fav-add", ix))
                        .xsmall()
                        .label(label)
                        .disabled(is_added || busy)
                        .on_click(cx.listener(move |this, _, _, cx| this.add(wanted.clone(), cx))),
                )
        });
        let rows: Vec<Div> = rows.collect();
        let failed = self.failed.as_ref().map(|(name, error)| {
            div().text_xs().text_color(theme.danger).child(trf!("No se pudo bajar «{name}»: {error}", "Couldn't download “{name}”: {error}"))
        });
        let empty = rows.is_empty().then(|| note(tr("Ninguno coincide.", "Nothing matches.").into()));
        v_flex().gap_1().child(self.chips(cx)).children(failed).children(empty).children(rows)
    }
}
