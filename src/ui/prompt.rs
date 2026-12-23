//! Los avisos con pregunta («Revisa esto antes de emitir», salir en directo…)
//! con el aspecto de la app. En Linux no los pinta el sistema, y los de GPUI
//! son una caja blanca que recorta el texto.

use super::palette;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// `PromptLevel::Warning`: el botón que sigue adelante va en rojo.
pub fn install(cx: &mut App) {
    cx.set_prompt_builder(|level, title, detail, actions, handle, window, cx| {
        let view = cx.new(|cx| PromptView {
            danger: !matches!(level, PromptLevel::Info),
            title: title.to_string().into(),
            lines: detail.unwrap_or_default().lines().map(|line| line.to_string().into()).collect(),
            actions: actions.to_vec(),
            focus: cx.focus_handle(),
        });
        handle.with_view(view, window, cx)
    });
}

struct PromptView {
    danger: bool,
    title: SharedString,
    lines: Vec<SharedString>,
    actions: Vec<PromptButton>,
    focus: FocusHandle,
}

impl PromptView {
    /// Los que la llevan de vuelta (Escape), y el que sigue adelante (Intro).
    fn find(&self, cancel: bool) -> Option<usize> {
        self.actions.iter().position(|action| action.is_cancel() == cancel)
    }
}

impl EventEmitter<PromptResponse> for PromptView {}

impl Focusable for PromptView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PromptView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Cancelar primero y lo que sigue adelante a la derecha, como en los demás diálogos.
        let mut order: Vec<usize> = (0..self.actions.len()).collect();
        order.sort_by_key(|ix| !self.actions[*ix].is_cancel());
        let buttons = order.into_iter().map(|ix| {
            let action = &self.actions[ix];
            let button = Button::new(("prompt", ix)).label(action.label().clone()).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(PromptResponse(ix));
            }));
            let button = match (action.is_cancel(), self.danger) {
                (true, _) => button.outline(),
                (false, true) => button.danger(),
                (false, false) => button.primary(),
            };
            div().debug_selector(move || format!("prompt-{ix}")).child(button)
        });
        let card = v_flex()
            .debug_selector(|| "prompt".into())
            .w(px(440.))
            .max_w(relative(0.9))
            .gap_3()
            .p_5()
            .rounded(px(12.))
            .bg(palette::panel())
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .text_color(theme.foreground)
            .child(div().w_full().text_base().font_semibold().child(self.title.clone()))
            .child(v_flex().w_full().gap_1p5().children(
                self.lines.iter().map(|line| div().w_full().text_sm().text_color(theme.muted_foreground).child(line.clone())),
            ))
            .child(h_flex().w_full().pt_2().gap_2().justify_end().children(buttons));
        div()
            .id("prompt-backdrop")
            .track_focus(&self.focus)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.6))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let ix = match ev.keystroke.key.as_str() {
                    "escape" => this.find(true),
                    // Con la tecla mantenida desde antes no se confirma nada.
                    "enter" if !ev.is_held => this.find(false),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(ix) = ix {
                    cx.emit(PromptResponse(ix));
                }
            }))
            .child(card)
    }
}
