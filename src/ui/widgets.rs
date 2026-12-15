//! Drawing pieces shared by the screens: big numbers, the voice waveform, the idle "breath",
//! a scrim behind dialogs, and small text helpers.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::{self, C, ACCENT, ACCENT2, DIM, LINE};


/// Three-row digits made of half blocks.
const DIGITS: [[&str; 3]; 10] = [
    ["█▀█", "█ █", "▀▀▀"],
    ["▀█ ", " █ ", "▀▀▀"],
    ["▀▀█", "█▀▀", "▀▀▀"],
    ["▀▀█", " ▀█", "▀▀▀"],
    ["█ █", "▀▀█", "  ▀"],
    ["█▀▀", "▀▀█", "▀▀▀"],
    ["█▀▀", "█▀█", "▀▀▀"],
    ["▀▀█", "  █", "  ▀"],
    ["█▀█", "█▀█", "▀▀▀"],
    ["█▀█", "▀▀█", "▀▀▀"],
];

fn glyph(ch: char) -> Option<[&'static str; 3]> {
    match ch {
        '0'..='9' => Some(DIGITS[ch as usize - '0' as usize]),
        '.' => Some([" ", " ", "▄"]),
        ',' => Some([" ", " ", "▄"]),
        ':' => Some(["▄", " ", "▀"]),
        '$' => Some(["▄█▀", "▀█▄", "▀▀ "]),
        '-' => Some(["   ", "▀▀▀", "   "]),
        ' ' => Some([" ", " ", " "]),
        _ => None,
    }
}

/// Width of `text` drawn by [`big_number`]: digits are 3 wide plus a gap, the rest as written.
pub fn big_width(text: &str, suffix: &str) -> u16 {
    let mut w = 0u16;
    for ch in text.chars() {
        w += match glyph(ch) {
            Some(g) => g[0].chars().count() as u16 + 1,
            None => 1,
        };
    }
    w + suffix.chars().count() as u16
}

/// Draws `text` in three-row digits at `area`, with `suffix` in small letters on the last row.
pub fn big_number(buf: &mut Buffer, area: Rect, text: &str, suffix: &str, color: Color) {
    if area.height < 3 {
        let line = Line::from(vec![
            Span::styled(text.to_owned(), Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(suffix.to_owned(), Style::new().fg(color)),
        ]);
        buf.set_line(area.x, area.y, &line, area.width);
        return;
    }
    let mut x = area.x;
    let right = area.x + area.width;
    for ch in text.chars() {
        let rows = glyph(ch).unwrap_or([" ", " ", ""]);
        let w = rows[0].chars().count() as u16;
        if x + w > right {
            return;
        }
        for (dy, row) in rows.iter().enumerate() {
            if glyph(ch).is_none() && dy == 2 {
                buf.set_string(x, area.y + 2, ch.to_string(), Style::new().fg(color).add_modifier(Modifier::BOLD));
                continue;
            }
            buf.set_string(x, area.y + dy as u16, row, Style::new().fg(color));
        }
        x += w + 1;
    }
    if !suffix.is_empty() && x < right {
        buf.set_stringn(x, area.y + 2, suffix, (right - x) as usize, Style::new().fg(color).add_modifier(Modifier::BOLD));
    }
}

const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The microphone levels as bars rising from the middle, newest on the right, shaded from
/// lavender to mint.
pub fn waveform(buf: &mut Buffer, area: Rect, levels: &[f32]) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let cols = area.width as usize;
    let start = levels.len().saturating_sub(cols);
    let shown = &levels[start..];
    let offset = cols - shown.len();
    // Upper half grows upwards, lower half mirrors it downwards.
    let half = (area.height as usize).div_ceil(2).max(1);
    let mid_y = area.y + (half as u16) - 1;
    for (i, &l) in shown.iter().enumerate() {
        let x = area.x + (offset + i) as u16;
        let t = (offset + i) as f32 / cols.max(1) as f32;
        let color = theme::mix(ACCENT, ACCENT2, t);
        // A soft curve so quiet speech still shows.
        let v = (l.clamp(0.0, 1.0).sqrt() * (half * 8) as f32).round() as usize;
        for row in 0..half {
            let filled = v.saturating_sub(row * 8).min(8);
            let up = mid_y.saturating_sub(row as u16);
            let ch = if filled == 0 && row == 0 { '·' } else { BARS[filled] };
            let style = if filled == 0 && row == 0 { Style::new().fg(theme::c(LINE)) } else { Style::new().fg(color) };
            if up >= area.y {
                buf[(x, up)].set_char(ch).set_style(style);
            }
            let down = mid_y + 1 + row as u16;
            if down < area.y + area.height && filled > 0 {
                // Below the middle the bar hangs from the top of the cell.
                let ch = if filled >= 8 { '█' } else if filled >= 4 { '▀' } else { '▔' };
                buf[(x, down)].set_char(ch).set_style(Style::new().fg(color).add_modifier(Modifier::DIM));
            }
        }
    }
}

/// whisp at rest: a slow, faint wave drifting across, so the screen breathes. Fills `area`
/// from the bottom, never more than about half of it.
pub fn breath(buf: &mut Buffer, area: Rect, tick: u64, color: C) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let phase = tick as f32 * 0.09;
    let rows = area.height as usize;
    let top = (rows * 8).max(4) as f32 * 0.55;
    for i in 0..area.width {
        let x = i as f32;
        let y = ((x * 0.16 + phase).sin() * 0.55 + (x * 0.05 - phase * 0.7).sin() * 0.45) * 0.5 + 0.5;
        let eighths = (1.0 + y * (top - 1.0)).round() as usize;
        let t = i as f32 / area.width.max(1) as f32;
        // Brightest in the middle, fading towards both edges.
        let fade = (1.0 - (t - 0.5).abs() * 2.0).clamp(0.0, 1.0);
        let style = Style::new().fg(theme::mix(theme::PANEL, color, 0.25 + fade * 0.6));
        for row in 0..rows {
            let fill = eighths.saturating_sub(row * 8).min(8);
            if fill == 0 {
                break;
            }
            let y = area.y + area.height - 1 - row as u16;
            buf[(area.x + i, y)].set_char(BARS[fill]).set_style(style);
        }
    }
}

/// Something is working: a bright stretch sliding along a quiet line.
pub fn shimmer(buf: &mut Buffer, area: Rect, tick: u64, color: C) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let w = area.width as i64;
    let span = (w / 5).clamp(6, 24);
    let head = (tick as i64 * 2) % (w + span) - span;
    for i in 0..w {
        let d = i - head;
        let t = if (0..span).contains(&d) { 1.0 - ((d as f32 / span as f32) - 0.5).abs() * 2.0 } else { 0.0 };
        let style = Style::new().fg(theme::mix(LINE, color, t));
        buf[(area.x + i as u16, area.y)].set_char('━').set_style(style);
    }
}

/// A thin bar for a share, `width` cells wide.
pub fn meter(width: usize, ratio: f32, color: C) -> Vec<Span<'static>> {
    let filled = ((ratio.clamp(0.0, 1.0) * width as f32).round() as usize).min(width);
    vec![
        Span::styled("━".repeat(filled), Style::new().fg(theme::c(color))),
        Span::styled("━".repeat(width - filled), Style::new().fg(theme::c(LINE))),
    ]
}

/// One bar per value, shaded from `a` to `b`, with `labels` under them on the last row.
pub fn bars(buf: &mut Buffer, area: Rect, values: &[u64], labels: &[String], a: C, b: C) {
    if area.height < 2 || area.width == 0 || values.is_empty() {
        return;
    }
    let n = values.len() as u16;
    let slot = (area.width / n).max(1);
    let bar_w = slot.saturating_sub(1).clamp(1, 5);
    let max = values.iter().copied().max().unwrap_or(0).max(1);
    let h = area.height - 1;
    let every = if slot >= 3 { 1 } else { 2 };
    for (i, &v) in values.iter().enumerate() {
        let x = area.x + i as u16 * slot + (slot - bar_w) / 2;
        if x + bar_w > area.right() {
            break;
        }
        let color = theme::mix(a, b, i as f32 / (n.max(2) - 1) as f32);
        let eighths = (v as f64 / max as f64 * f64::from(h) * 8.0).round() as u16;
        let eighths = if v > 0 { eighths.max(1) } else { 0 };
        for row in 0..h {
            let y = area.y + h - 1 - row;
            let fill = eighths.saturating_sub(row * 8).min(8);
            let (ch, style) = match fill {
                0 if row == 0 => ('▁', Style::new().fg(theme::c(LINE))),
                0 => continue,
                f => (BARS[f as usize], Style::new().fg(color)),
            };
            for dx in 0..bar_w {
                buf[(x + dx, y)].set_char(ch).set_style(style);
            }
        }
        if i % every == 0 {
            if let Some(l) = labels.get(i) {
                let lx = area.x + i as u16 * slot + slot.saturating_sub(l.chars().count() as u16) / 2;
                buf.set_stringn(lx, area.y + h, l, slot.max(2) as usize, Style::new().fg(theme::c(DIM)));
            }
        }
    }
}

/// Dims everything already drawn, for a dialog to stand out.
pub fn scrim(buf: &mut Buffer, area: Rect) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            cell.set_fg(theme::c(DIM));
            cell.modifier.remove(Modifier::BOLD);
        }
    }
}

pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(height.min(area.height))]).flex(Flex::Center).areas(area);
    let [h] = Layout::horizontal([Constraint::Length(width.min(area.width))]).flex(Flex::Center).areas(v);
    h
}

/// Cuts `text` to `max` characters with an ellipsis.
pub fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

/// The last `max` characters of `text`, starting at a word.
pub fn tail(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().skip(n - max).collect();
    match cut.find(' ') {
        Some(i) if i < 20 => format!("…{}", &cut[i..]),
        _ => format!("…{cut}"),
    }
}

/// 1234 → "1.2k".
pub fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// 75 s → "1:15".
pub fn clock(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// Fuzzy match: every character of `query` appears in `text` in order. Higher is better.
pub fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut qi, mut score, mut last) = (0usize, 0i32, None::<usize>);
    for (i, &ch) in t.iter().enumerate() {
        if qi < q.len() && ch == q[qi] {
            score += 1;
            if last == Some(i.wrapping_sub(1)) {
                score += 3; // runs of matches
            }
            if i == 0 || !t[i - 1].is_alphanumeric() {
                score += 4; // start of a word
            }
            last = Some(i);
            qi += 1;
        }
    }
    // The text starting with what was typed is the best match of all.
    if t.starts_with(&q[..]) {
        score += 3;
    }
    (qi == q.len()).then_some(score - t.len() as i32 / 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_prefers_word_starts() {
        assert!(fuzzy("nm", "Name the speakers").is_some());
        assert!(fuzzy("xyz", "Name").is_none());
        let a = fuzzy("set", "Settings").unwrap();
        let b = fuzzy("set", "Reset the list").unwrap();
        assert!(a > b);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(clock(75), "1:15");
        assert_eq!(clock(3725), "1:02:05");
        assert_eq!(compact(1234), "1.2k");
        assert!(tail("one two three four five six", 12).starts_with('…'));
        assert_eq!(big_width("12", " min"), 8 + 4);
    }
}
