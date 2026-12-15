//! Colours and small building blocks for the terminal UI.
//!
//! Every colour has a 24-bit value and a 256-colour stand-in. whisp uses the 24-bit values when
//! the terminal says it can show them (`COLORTERM=truecolor`: Ghostty, iTerm, WezTerm, kitty, and
//! Terminal.app on macOS 26), and the stand-ins elsewhere, so it looks right everywhere.

use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding};

static TRUE_COLOR: AtomicBool = AtomicBool::new(false);

/// Reads `COLORTERM` once at start.
pub fn detect() {
    let tc = std::env::var("COLORTERM").map(|v| v == "truecolor" || v == "24bit").unwrap_or(false);
    set_true_color(tc);
}

pub fn set_true_color(on: bool) {
    TRUE_COLOR.store(on, Ordering::Relaxed);
}

/// A colour that picks its 24-bit or 256-colour form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct C(pub u8, pub u8, pub u8, pub u8);

impl From<C> for Color {
    fn from(c: C) -> Color {
        if TRUE_COLOR.load(Ordering::Relaxed) {
            Color::Rgb(c.0, c.1, c.2)
        } else {
            Color::Indexed(c.3)
        }
    }
}

// Surfaces, from the page outwards.
pub const BG: C = C(22, 22, 30, 234);
pub const PANEL: C = C(30, 30, 41, 235);
pub const RAISED: C = C(40, 40, 55, 236);
pub const SELECT: C = C(52, 50, 76, 238);
pub const LINE: C = C(62, 62, 82, 239);

// Text.
pub const FG: C = C(226, 226, 238, 254);
pub const MUTED: C = C(150, 150, 172, 246);
pub const DIM: C = C(98, 98, 120, 242);
pub const INK: C = C(18, 18, 26, 233);

// Meaning.
pub const ACCENT: C = C(167, 139, 250, 141); // lavender: whisp itself
pub const ACCENT2: C = C(94, 234, 212, 86); // mint: meetings
pub const SKY: C = C(125, 211, 252, 117);
pub const OK: C = C(134, 239, 172, 120);
pub const WARN: C = C(252, 211, 77, 221);
pub const BAD: C = C(251, 113, 133, 204);
pub const PINK: C = C(244, 114, 182, 205);

/// Colours given to speakers, in turn.
const SPEAKERS: [C; 8] = [
    C(125, 211, 252, 117), // sky
    C(253, 186, 116, 215), // peach
    C(216, 180, 254, 183), // lilac
    C(190, 242, 100, 155), // lime
    C(253, 164, 175, 217), // rose
    C(253, 230, 138, 229), // butter
    C(165, 243, 252, 159), // ice
    C(249, 168, 212, 218), // pink
];

pub fn c(c: C) -> Color {
    c.into()
}

pub fn fg(c: C) -> Style {
    Style::new().fg(c.into())
}

pub fn bold(c: C) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}

/// A stable colour per speaker name; you are always green.
pub fn speaker(name: &str, me: &str) -> Color {
    if name == me {
        return OK.into();
    }
    let h = name.bytes().fold(2166136261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619));
    SPEAKERS[h as usize % SPEAKERS.len()].into()
}

/// Mixes two colours, `t` from 0 (a) to 1 (b). 256-colour terminals get whichever is closer.
pub fn mix(a: C, b: C, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    if TRUE_COLOR.load(Ordering::Relaxed) {
        let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
        Color::Rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
    } else if t < 0.5 {
        Color::Indexed(a.3)
    } else {
        Color::Indexed(b.3)
    }
}

/// The edge of a hot card: a thin bar down its left side.
const STRIPE: ratatui::symbols::border::Set = ratatui::symbols::border::Set {
    vertical_left: "▎",
    ..ratatui::symbols::border::PLAIN
};
/// The edge of a plain card: blank, so it lines up with hot cards.
const EDGE: ratatui::symbols::border::Set = ratatui::symbols::border::Set {
    vertical_left: " ",
    ..ratatui::symbols::border::PLAIN
};

/// A card: a filled block with its title on the first row and no box around it. Box lines sit
/// in the middle of a cell, so a filled, boxed card shows a sliver of fill outside its line;
/// cards without boxes look clean in every terminal and font.
pub fn panel(title: &str, color: C) -> Block<'static> {
    let mut b = Block::new()
        .borders(Borders::LEFT)
        .border_set(EDGE)
        .style(Style::new().bg(PANEL.into()))
        .padding(Padding { left: 1, right: 2, top: u16::from(title.is_empty()), bottom: 0 });
    if !title.is_empty() {
        b = b.title(Line::from(vec![Span::raw(" "), Span::styled(title.to_owned(), bold(color))]));
    }
    b
}

/// A panel that draws the eye (something live, or waiting for you).
pub fn panel_hot(title: &str, color: C) -> Block<'static> {
    panel(title, color).border_set(STRIPE).border_style(fg(color))
}

/// A section heading inside a page: `TITLE ─────`.
pub fn heading(title: &str, color: C, width: u16) -> Line<'static> {
    let rule = (width as usize).saturating_sub(title.chars().count() + 1);
    Line::from(vec![Span::styled(format!("{title} "), bold(color)), Span::styled("─".repeat(rule), fg(LINE))])
}

/// A plain surface with no border.
pub fn surface(color: C) -> Block<'static> {
    Block::new().borders(Borders::NONE).style(Style::new().bg(color.into()))
}

/// A key and what it does, for the footer.
pub fn hint(key: &str, label: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!(" {key} "), Style::new().fg(FG.into()).bg(RAISED.into()).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {label}   "), fg(MUTED)),
    ]
}

/// A small filled label.
pub fn badge(text: &str, bg: C) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(INK.into()).bg(bg.into()).add_modifier(Modifier::BOLD))
}

/// A soft label: coloured text on a raised surface.
pub fn chip(text: &str, color: C) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(color.into()).bg(RAISED.into()))
}

/// A shortcut shown as a key cap.
pub fn keycap(text: &str) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(ACCENT.into()).bg(RAISED.into()).add_modifier(Modifier::BOLD))
}

pub fn label(text: &str) -> Span<'static> {
    Span::styled(text.to_owned(), fg(MUTED))
}

pub fn dim(text: &str) -> Span<'static> {
    Span::styled(text.to_owned(), fg(DIM))
}

/// An on/off switch: `●━━ On` or `━━○ Off`.
pub fn switch(on: bool) -> Vec<Span<'static>> {
    if on {
        vec![Span::styled("━━●", bold(OK)), Span::styled(" On", bold(OK))]
    } else {
        vec![Span::styled("○━━", fg(DIM)), Span::styled(" Off", fg(MUTED))]
    }
}

/// Green when fast, amber when slow, red when very slow.
pub fn speed(ms: u32) -> Color {
    match ms {
        0..=900 => OK.into(),
        901..=2500 => WARN.into(),
        _ => BAD.into(),
    }
}

/// Braille spinner frame for a tick counter.
pub fn spinner(tick: u64) -> &'static str {
    const F: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    F[(tick % F.len() as u64) as usize]
}
