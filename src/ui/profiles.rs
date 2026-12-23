//! El menú de perfiles de la barra superior.

use super::dialogs;
use super::main_view::MainView;
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::Sizable as _;
use gpui_kit::*;

pub fn menu_button(main: &Entity<MainView>, current: String) -> impl IntoElement {
    let weak = main.downgrade();
    Button::new("profile")
        .ghost()
        .xsmall()
        .label(current)
        .dropdown_caret(true)
        .tooltip(tr("Perfil: sus escenas, calidad, audio y botonera", "Profile: its scenes, quality, audio and soundboard"))
        .dropdown_menu(move |mut menu, _, cx| {
            let Ok((current, names)) = weak.read_with(cx, |m, _| (m.profile_name(), m.profile_names())) else { return menu };
            menu = menu.label(tr("Perfiles", "Profiles"));
            for name in &names {
                let (weak, target) = (weak.clone(), name.clone());
                menu = menu.item(PopupMenuItem::new(name.clone()).checked(*name == current).on_click(move |_, window, cx| {
                    weak.update(cx, |m, cx| m.switch_profile(&target, window, cx)).ok();
                }));
            }
            let item = |label: &'static str, f: fn(&mut MainView, &mut Window, &mut Context<MainView>)| {
                let weak = weak.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    weak.update(cx, |m, cx| f(m, window, cx)).ok();
                })
            };
            menu.separator()
                .item(item(tr("Nuevo perfil a partir de este…", "New profile from this one…"), |m, window, cx| {
                    dialogs::ask_name(
                        tr("Nuevo perfil", "New profile"),
                        tr("Nombre del perfil", "Profile name"),
                        String::new(),
                        tr("Crear", "Create"),
                        window,
                        cx,
                        |m, name, window, cx| m.new_profile(name, window, cx),
                    );
                    let _ = m;
                }))
                .item(item(tr("Nuevo perfil vacío…", "New empty profile…"), |m, window, cx| {
                    dialogs::ask_name(
                        tr("Nuevo perfil vacío", "New empty profile"),
                        tr("Nombre del perfil", "Profile name"),
                        String::new(),
                        tr("Crear", "Create"),
                        window,
                        cx,
                        |m, name, window, cx| m.new_blank_profile(name, window, cx),
                    );
                    let _ = m;
                }))
                .item(item(tr("Cambiar el nombre…", "Rename…"), |m, window, cx| {
                    dialogs::ask_name(
                        tr("Cambiar el nombre del perfil", "Rename the profile"),
                        tr("Nombre del perfil", "Profile name"),
                        m.profile_name(),
                        tr("Guardar", "Save"),
                        window,
                        cx,
                        |m, name, window, cx| m.rename_profile(name, window, cx),
                    );
                }))
                .item(item(tr("Eliminar…", "Delete…"), |m, window, cx| m.delete_profile(window, cx)).disabled(names.len() < 2))
                .separator()
                .item(item(tr("Exportar a un archivo…", "Export to a file…"), |m, window, cx| m.export_profile(window, cx)))
                .item(item(tr("Importar de un archivo…", "Import from a file…"), |m, window, cx| m.import_profile(window, cx)))
                .separator()
                .item(item(tr("Subir a mi cuenta de Google", "Upload to my Google account"), |m, window, cx| m.upload_profile(window, cx)))
                .item(item(tr("Traer de mi cuenta de Google", "Bring from my Google account"), |m, window, cx| m.download_profiles(window, cx)))
        })
}
