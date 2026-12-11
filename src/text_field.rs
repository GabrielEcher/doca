//! Campo de texto de uma linha: digitação, Backspace, Ctrl+A/C/X/V, Esc (limpa), Enter (emite `Submit`).
// ponytail: o cursor fica sempre no fim, a seleção é tudo-ou-nada (Ctrl+A), sem IME; use como base o
// examples/input.rs do gpui (EntityInputHandler) se um dia for preciso editar no meio do texto.

use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton, SharedString, Window, div,
    prelude::*, px, rgb,
};

use crate::ui::{ACCENT, BORDER, CARD, FAINT, MUTED, SELECTION, TEXT, icon};

/// Evento emitido quando o usuário aperta Enter no campo.
pub struct Submit;

/// Campo de texto de uma linha (o gpui não traz um pronto).
pub struct TextField {
    pub text: String,
    /// Todo o texto está selecionado (Ctrl+A): a próxima edição o substitui.
    selected: bool,
    placeholder: SharedString,
    icon: Option<&'static str>,
    focus: FocusHandle,
}

impl EventEmitter<Submit> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    /// Cria o campo vazio, com o texto de dica (`placeholder`) e um ícone opcional.
    pub fn new(placeholder: &'static str, icon: Option<&'static str>, cx: &mut Context<Self>) -> Self {
        Self { text: String::new(), selected: false, placeholder: placeholder.into(), icon, focus: cx.focus_handle() }
    }

    /// Troca o texto inteiro (ex.: ao escolher uma sugestão).
    pub fn set(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.selected = false;
        cx.notify();
    }

    /// Apaga o texto.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.selected = false;
        cx.notify();
    }

    /// Trata cada tecla: digitação, Backspace, Ctrl+A/C/X/V, Esc e Enter.
    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        // AltGr (ex.: "/" em alguns layouts) chega como ctrl+alt, então os atalhos exigem ctrl sem alt.
        let ctrl = m.control && !m.alt;
        let selected = std::mem::take(&mut self.selected);
        match ks.key.as_str() {
            "a" if ctrl => self.selected = !self.text.is_empty(),
            "c" | "x" if ctrl && selected => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone()));
                if ks.key == "x" {
                    self.text.clear();
                } else {
                    self.selected = true;
                }
            }
            "backspace" | "delete" if selected || m.control => self.text.clear(),
            "backspace" => {
                self.text.pop();
            }
            "escape" => self.text.clear(),
            "enter" => cx.emit(Submit),
            "v" if ctrl => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    if selected {
                        self.text.clear();
                    }
                    self.text.push_str(t.lines().next().unwrap_or_default().trim());
                }
            }
            _ => match &ks.key_char {
                Some(c) if ev.prefer_character_input || !(m.control || m.alt || m.platform) => {
                    if selected {
                        self.text.clear(); // digitar substitui a seleção
                    }
                    self.text.push_str(c);
                }
                _ => {
                    self.selected = selected; // teclas que não tratamos (setas, Shift…) mantêm a seleção
                    return;
                }
            },
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let selected = focused && self.selected;
        let shown = if self.text.is_empty() { self.placeholder.clone() } else { self.text.clone().into() };
        div()
            .id("text-field")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.selected = false;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .w_full()
            .h(px(34.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { BORDER }))
            .bg(rgb(CARD))
            .cursor_text()
            .children(self.icon.map(|n| icon(n, FAINT)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    // Texto longo transborda para a esquerda, mantendo o fim e o cursor visíveis.
                    .justify_end()
                    .when(focused && self.text.is_empty(), |d| d.child(caret()))
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(rgb(if self.text.is_empty() { MUTED } else { TEXT }))
                            .when(selected, |d| d.bg(rgb(SELECTION)).rounded_sm())
                            .child(shown),
                    )
                    .when(focused && !selected && !self.text.is_empty(), |d| d.child(caret()))
                    .child(div().flex_1()),
            )
    }
}

/// Barra vertical que marca o cursor.
fn caret() -> gpui::Div {
    div().w(px(1.)).h(px(16.)).flex_none().bg(rgb(TEXT))
}
