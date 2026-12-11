//! Visual theme ("cartões"): colors, icons and small building blocks shared by the views.

use std::borrow::Cow;

use gpui::{
    AnyView, App, AssetSource, Div, ElementId, FontWeight, SharedString, Stateful, Svg, Window, div, prelude::*, px,
    rgb, svg,
};

pub const FONT: &str = "Inter Variable Text";
pub const MONO: &str = "Consolas";

pub const BG: u32 = 0x0d0d0f;
pub const RAIL: u32 = 0x16161a;
pub const CARD: u32 = 0x18181d;
/// Faixa de cabeçalho de um cartão, um tom mais clara que as linhas.
pub const CARD_HEADER: u32 = 0x202027;
pub const RAISED: u32 = 0x222228;
pub const HOVER: u32 = 0x2a2a31;
pub const ROW_HOVER: u32 = 0x1f1f25;
/// Bordas externas: cartões e controles.
pub const BORDER: u32 = 0x33333c;
/// Linhas entre as linhas de um cartão.
pub const DIVIDER: u32 = 0x25252c;
pub const TEXT: u32 = 0xededef;
pub const SUBTLE: u32 = 0xa1a1aa;
pub const MUTED: u32 = 0x8a8a93;
pub const FAINT: u32 = 0x6b6b74;
pub const ACCENT: u32 = 0x8b5cf6;
pub const ACCENT_HOVER: u32 = 0x7c4ee4;
pub const ACCENT_SOFT: u32 = 0x2a2340;
pub const ACCENT_TEXT: u32 = 0xc4b5fd;
pub const LINK: u32 = 0xa78bfa;
pub const SELECTION: u32 = 0x4c3a8a;
pub const GREEN: u32 = 0x6ee7b7;
pub const GREEN_BG: u32 = 0x123528;
pub const RED: u32 = 0xfda4af;
pub const RED_BG: u32 = 0x3b1418;
pub const AMBER: u32 = 0xfcd34d;
pub const AMBER_BG: u32 = 0x3a2a0c;
pub const WHITE: u32 = 0xffffff;

// ---------- ícones ----------

/// Serve os ícones abaixo como assets SVG: `svg().path("play")` carrega `icon_body("play")`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let body = icon_body(path);
        debug_assert!(body.is_some(), "unknown icon {path}");
        Ok(body.map(|b| {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{b}</svg>"##
            );
            Cow::Owned(svg.into_bytes())
        }))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// Ícones de contorno no estilo do Tabler (24×24, traço de 2px).
fn icon_body(name: &str) -> Option<&'static str> {
    Some(match name {
        "containers" => r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M12 12l8-4.5M12 12v9M12 12L4 7.5"/>"#,
        "images" => r#"<path d="M12 4L4 8l8 4 8-4z"/><path d="M4 12l8 4 8-4"/><path d="M4 16l8 4 8-4"/>"#,
        "volumes" => r#"<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v6c0 1.7 3.6 3 8 3s8-1.3 8-3V6"/><path d="M4 12v6c0 1.7 3.6 3 8 3s8-1.3 8-3v-6"/>"#,
        "search" => r#"<circle cx="10" cy="10" r="7"/><path d="M21 21l-6-6"/>"#,
        "play" => r#"<path d="M7 4v16l13-8z"/>"#,
        "stop" => r#"<rect x="5" y="5" width="14" height="14" rx="2"/>"#,
        "restart" => r#"<path d="M20 11a8.1 8.1 0 0 0-15.5-2M4 5v4h4"/><path d="M4 13a8.1 8.1 0 0 0 15.5 2M20 19v-4h-4"/>"#,
        "terminal" => r#"<path d="M8 9l3 3-3 3M13 15h3"/><rect x="3" y="4" width="18" height="16" rx="2"/>"#,
        "logs" => r#"<path d="M14 3v4a1 1 0 0 0 1 1h4"/><path d="M17 21H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h7l5 5v11a2 2 0 0 1-2 2zM9 9h1M9 13h6M9 17h6"/>"#,
        "more" => r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#,
        "trash" => r#"<path d="M4 7h16M10 11v6M14 11v6M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2l1-12M9 7V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3"/>"#,
        "chevron-down" => r#"<path d="M6 9l6 6 6-6"/>"#,
        "chevron-right" => r#"<path d="M9 6l6 6-6 6"/>"#,
        "download" => r#"<path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2M7 11l5 5 5-5M12 4v12"/>"#,
        "close" => r#"<path d="M18 6L6 18M6 6l12 12"/>"#,
        "copy" => r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>"#,
        "info" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 8h.01M11 12h1v4h1"/>"#,
        "broom" => r#"<path d="M19 4l-7 7M8 11l5 5M3 21l2-6 3-4 5 5-4 3-6 2zM9 15l-2 2"/>"#,
        _ => return None,
    })
}

/// Um ícone; elementos svg não herdam a cor do texto, então ela é passada explicitamente.
pub fn icon(name: &'static str, color: u32) -> Svg {
    svg().path(name).size(px(16.)).flex_none().text_color(rgb(color))
}

// ---------- dica (tooltip) ----------

/// Balão de dica (tooltip).
pub struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .font_family(FONT)
            .text_size(px(12.))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(HOVER))
            .border_1()
            .border_color(rgb(BORDER))
            .text_color(rgb(TEXT))
            .child(self.0.clone())
    }
}

/// Cria a dica de um elemento: `.tooltip(tip("texto"))`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

// ---------- botões e peças pequenas ----------

/// Cor de um botão: Primary (violeta), Secondary (cinza), Success (verde), Danger (vermelho).
#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Primary,
    Secondary,
    Success,
    Danger,
}

impl Tone {
    /// (frente, fundo, fundo ao passar o mouse)
    fn colors(self) -> (u32, u32, u32) {
        match self {
            Tone::Primary => (WHITE, ACCENT, ACCENT_HOVER),
            Tone::Secondary => (SUBTLE, RAISED, HOVER),
            Tone::Success => (GREEN, GREEN_BG, 0x17442f),
            Tone::Danger => (RED, RAISED, HOVER),
        }
    }
}

/// Botão quadrado só com ícone.
pub fn icon_button(id: impl Into<ElementId>, name: &'static str, tone: Tone) -> Stateful<Div> {
    let (fg, bg, hover) = tone.colors();
    div()
        .id(id)
        .size(px(26.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(rgb(bg))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .child(icon(name, fg).size(px(15.)))
}

/// Botão com texto e, opcionalmente, um ícone.
pub fn text_button(id: impl Into<ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>, tone: Tone) -> Stateful<Div> {
    let (fg, bg, hover) = tone.colors();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(28.))
        .px_3()
        .rounded_lg()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .children(icon_name.map(|n| icon(n, fg).size(px(14.))))
        .child(label.into())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Ok,
    Warn,
    Bad,
    Idle,
}

/// Etiqueta de estado (Rodando, Parado…), colorida conforme o `Kind`.
pub fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: Kind) -> Stateful<Div> {
    let (fg, bg) = match kind {
        Kind::Ok => (GREEN, GREEN_BG),
        Kind::Warn => (AMBER, AMBER_BG),
        Kind::Bad => (RED, RED_BG),
        Kind::Idle => (SUBTLE, RAISED),
    };
    div()
        .id(id)
        .flex_none()
        .px(px(9.))
        .py(px(2.))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.))
        .child(label.into())
}

/// Etiqueta cinza pequena (ex.: "CPU 3,2%").
pub fn chip(text: impl Into<SharedString>) -> Div {
    div().flex_none().px_2().py(px(3.)).rounded_md().bg(rgb(RAISED)).text_color(rgb(SUBTLE)).text_size(px(11.)).child(text.into())
}

/// Cartão com borda e cantos arredondados; as linhas ficam dentro dele.
pub fn card() -> Div {
    div().flex().flex_col().flex_none().rounded_xl().bg(rgb(CARD)).border_1().border_color(rgb(BORDER)).overflow_hidden()
}

/// "Avatar" quadrado de um cartão de projeto (iniciais ou um ícone ficam dentro).
pub fn avatar() -> Div {
    div()
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_lg()
        .bg(rgb(ACCENT_SOFT))
        .text_color(rgb(ACCENT_TEXT))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
}

/// O logo do doca: um "d" feito de containers empilhados (mesmo desenho de assets/doca.ico, grade de 64 unidades).
pub fn logo(size: f32) -> Div {
    let k = size / 64.;
    let block = |x: f32, y: f32, w: f32, h: f32, color: u32| {
        div().absolute().left(px(x * k)).top(px(y * k)).w(px(w * k)).h(px(h * k)).rounded(px(2.5 * k)).bg(rgb(color))
    };
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .rounded(px(15. * k))
        .bg(rgb(0x18181c))
        .child(block(36., 9., 15., 13., ACCENT_TEXT))
        .child(block(36., 25., 15., 13., LINK))
        .child(block(36., 41., 15., 13., ACCENT))
        .child(block(13., 25., 20., 13., LINK))
        .child(block(13., 41., 20., 13., ACCENT))
}

/// Gráfico de barras das últimas `slots` amostras na escala de `max`: a mais nova à direita, espaços sem uso vazios à
/// esquerda. Quem chama define a largura; as barras a dividem por igual.
pub fn spark(values: &[f32], max: f32, slots: usize, height: f32, color: u32) -> Div {
    let shown = &values[values.len().saturating_sub(slots)..];
    div()
        .flex()
        .items_end()
        .gap(px(1.))
        .h(px(height))
        .children((0..slots - shown.len()).map(|_| div().flex_1()))
        .children(shown.iter().map(|&v| {
            div().flex_1().h(px((height * v / max.max(f32::EPSILON)).clamp(1., height))).rounded_t(px(1.)).bg(rgb(color))
        }))
}

// ---------- auxiliares de texto ----------

/// "loja_diamaju_api" → "LD", "redis" → "RE".
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split(['_', '-', ' ', '.']).filter(|w| !w.is_empty()).collect();
    let s: String = match words.as_slice() {
        [] => String::new(),
        [one] => one.chars().take(2).collect(),
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
    };
    s.to_uppercase()
}

/// Vírgula decimal brasileira: 1.25 → "1,3%".
pub fn percent(v: f64) -> String {
    // + 0.0 transforma -0.0 (a soma de um iterador f64 vazio) em 0.0
    format!("{:.1}%", v + 0.0).replace('.', ",")
}

/// Tamanhos com vírgula decimal brasileira: "1,2 MB".
pub fn bytes(n: u64) -> String {
    crate::docker::human_bytes(n).replace('.', ",")
}

/// Durações humanas do Docker ("2 hours", "About a minute") → "2 h", "1 min".
pub fn short_duration(s: &str) -> String {
    let s = s.trim();
    match s {
        "Less than a second" => return "1 s".into(),
        "About a minute" => return "1 min".into(),
        "About an hour" => return "1 h".into(),
        _ => {}
    }
    let mut words = s.split_whitespace();
    let (Some(n), Some(unit)) = (words.next(), words.next()) else { return s.into() };
    let unit = match unit.trim_end_matches('s') {
        "second" => "s",
        "minute" => "min",
        "hour" => "h",
        "day" => "d",
        "week" => "sem",
        "month" => "meses",
        "year" => "anos",
        _ => return s.into(),
    };
    format!("{n} {unit}")
}

/// O estado de um container como rótulo curto da etiqueta, sua cor e uma dica mais longa.
pub fn status_label(state: &str, status: &str) -> (String, Kind, String) {
    // "Up 2 hours (healthy)" → "2 hours"; "Exited (1) 3 days ago" → "3 days"
    let up = || short_duration(status.trim_start_matches("Up ").split(" (").next().unwrap_or(""));
    let ago = || short_duration(status.rsplit_once(") ").map_or("", |(_, t)| t).trim_end_matches(" ago"));
    let code = || status.split_once('(').and_then(|(_, r)| r.split_once(')')).and_then(|(c, _)| c.parse::<i64>().ok());
    match state {
        "running" if status.contains("(unhealthy)") => (format!("Instável · {}", up()), Kind::Warn, "Rodando, mas o healthcheck está falhando".into()),
        "running" if status.contains("health: starting") => (format!("Iniciando · {}", up()), Kind::Warn, "Aguardando o healthcheck".into()),
        "running" => (format!("Rodando · {}", up()), Kind::Ok, format!("Rodando há {}", up())),
        "paused" => ("Pausado".into(), Kind::Warn, format!("Pausado · iniciado há {}", up())),
        "restarting" => ("Reiniciando".into(), Kind::Warn, format!("Reiniciando após sair com código {}", code().unwrap_or(0))),
        "exited" => match code() {
            None | Some(0) => ("Parado".into(), Kind::Idle, format!("Parou há {}", ago())),
            // 137/143: morto por SIGKILL/SIGTERM, normalmente uma parada pedida.
            Some(c @ (137 | 143)) => (format!("Parado · código {c}"), Kind::Idle, format!("Parado por sinal há {}", ago())),
            Some(c) => (format!("Erro · código {c}"), Kind::Bad, format!("Saiu com código {c} há {}", ago())),
        },
        "created" => ("Criado".into(), Kind::Idle, "Criado, nunca iniciado".into()),
        "dead" => ("Morto".into(), Kind::Bad, "O Docker não conseguiu parar ou remover este container".into()),
        "removing" => ("Removendo".into(), Kind::Idle, "Sendo removido".into()),
        other => (other.into(), Kind::Idle, status.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_statuses() {
        let l = |state, status| {
            let (label, kind, tip) = status_label(state, status);
            (label, kind as u8, tip)
        };
        assert_eq!(l("running", "Up 2 hours"), ("Rodando · 2 h".into(), Kind::Ok as u8, "Rodando há 2 h".into()));
        assert_eq!(l("running", "Up About a minute (healthy)").0, "Rodando · 1 min");
        assert_eq!(l("running", "Up 5 minutes (unhealthy)").0, "Instável · 5 min");
        assert_eq!(l("exited", "Exited (0) 3 days ago"), ("Parado".into(), Kind::Idle as u8, "Parou há 3 d".into()));
        assert_eq!(l("exited", "Exited (1) 2 weeks ago"), ("Erro · código 1".into(), Kind::Bad as u8, "Saiu com código 1 há 2 sem".into()));
        assert_eq!(l("exited", "Exited (137) Less than a second ago").1, Kind::Idle as u8);
        assert_eq!(l("paused", "Up 3 hours (Paused)").2, "Pausado · iniciado há 3 h");
        assert_eq!(short_duration("Weird text"), "Weird text");
    }

    #[test]
    fn makes_initials_and_icons() {
        assert_eq!(initials("loja_diamaju_api"), "LD");
        assert_eq!(initials("redis"), "RE");
        assert_eq!(initials("doca-teste"), "DT");
        assert_eq!(percent(1.25), "1,2%");
        for name in [
            "containers", "images", "volumes", "search", "play", "stop", "restart", "terminal", "logs", "more", "trash",
            "chevron-down", "chevron-right", "download", "close", "copy", "info", "broom",
        ] {
            assert!(icon_body(name).is_some(), "{name}");
        }
    }
}
