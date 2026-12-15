//! Colours and small building blocks for the terminal UI. 256-colour indices, so the look is the
//! same in Terminal.app (no true colour) and in iTerm, Ghostty or WezTerm.

use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding};

pub const ACCENT: Color = Color::Indexed(141); // lavender
pub const ACCENT2: Color = Color::Indexed(80); // teal
pub const OK: Color = Color::Indexed(114); // green
pub const WARN: Color = Color::Indexed(221); // amber
pub const BAD: Color = Color::Indexed(203); // coral red
pub const MUTED: Color = Color::Indexed(246);
pub const DIM: Color = Color::Indexed(240);
pub const SURFACE: Color = Color::Indexed(236);
pub const SELECT: Color = Color::Indexed(238);
pub const INK: Color = Color::Indexed(234);

/// Colours given to speakers, in turn.
const SPEAKERS: [Color; 8] = [
    Color::Indexed(117), // sky
    Color::Indexed(215), // peach
    Color::Indexed(183), // lilac
    Color::Indexed(150), // sage
    Color::Indexed(210), // salmon
    Color::Indexed(229), // butter
    Color::Indexed(152), // ice
    Color::Indexed(218), // pink
];

/// A stable colour per speaker name; you are always green.
pub fn speaker(name: &str, me: &str) -> Color {
    if name == me {
        return OK;
    }
    let h = name.bytes().fold(2166136261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619));
    SPEAKERS[h as usize % SPEAKERS.len()]
}

/// A rounded card with a coloured title.
pub fn card(title: &str, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(Line::from(vec![
            Span::styled(" ", Style::new()),
            Span::styled(title.to_owned(), Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(" ", Style::new()),
        ]))
        .padding(Padding::horizontal(1))
}

/// A card that draws the eye (alerts, the card being edited).
pub fn card_hot(title: &str, color: Color) -> Block<'static> {
    card(title, color).border_set(border::ROUNDED).border_style(Style::new().fg(color))
}

/// A key and what it does, for the footer: `␣m␣ meeting`.
pub fn hint(key: &str, label: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!(" {key} "), Style::new().fg(INK).bg(MUTED).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {label}  "), Style::new().fg(MUTED)),
    ]
}

/// A small filled label: `␣ON␣`.
pub fn badge(text: &str, bg: Color) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(INK).bg(bg).add_modifier(Modifier::BOLD))
}

/// A shortcut shown as a key cap.
pub fn keycap(text: &str) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(ACCENT).bg(SURFACE).add_modifier(Modifier::BOLD))
}

pub fn label(text: &str) -> Span<'static> {
    Span::styled(text.to_owned(), Style::new().fg(MUTED))
}

pub fn on_off(on: bool) -> Span<'static> {
    if on { badge("ON", OK) } else { badge("OFF", DIM) }
}

/// Green when fast, amber when slow, red when very slow.
pub fn speed(ms: u32) -> Color {
    match ms {
        0..=900 => OK,
        901..=2500 => WARN,
        _ => BAD,
    }
}
