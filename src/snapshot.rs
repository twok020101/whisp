//! Test helper: draws a ratatui buffer as an HTML page, so a screenshot shows the real colours.

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

fn indexed(i: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ];
    match i {
        0..=15 => BASE[i as usize],
        16..=231 => {
            let i = i - 16;
            let c = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (c(i / 36), c((i / 6) % 6), c(i % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}

fn css(c: Color, default: &str) -> String {
    let (r, g, b) = match c {
        Color::Reset => return default.to_owned(),
        Color::Black => indexed(0),
        Color::Red => indexed(1),
        Color::Green => indexed(2),
        Color::Yellow => indexed(3),
        Color::Blue => indexed(4),
        Color::Magenta => indexed(5),
        Color::Cyan => indexed(6),
        Color::Gray => indexed(7),
        Color::DarkGray => indexed(8),
        Color::LightRed => indexed(9),
        Color::LightGreen => indexed(10),
        Color::LightYellow => indexed(11),
        Color::LightBlue => indexed(12),
        Color::LightMagenta => indexed(13),
        Color::LightCyan => indexed(14),
        Color::White => indexed(15),
        Color::Indexed(i) => indexed(i),
        Color::Rgb(r, g, b) => (r, g, b),
    };
    format!("rgb({r},{g},{b})")
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The buffer as an HTML page, one `<span>` per cell, on a dark terminal background.
pub fn html(buf: &Buffer, bg: &str) -> String {
    let mut out = format!(
        "<!DOCTYPE html><html><head><meta charset=utf-8><style>\
         body{{margin:0;background:{bg}}}pre{{margin:0;padding:12px;font:15px/1.25 'DejaVu Sans Mono',Menlo,monospace;color:#ddd}}\
         span{{display:inline-block;width:1ch;white-space:pre;overflow:visible}}</style></head><body><pre>"
    );
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            let w = unicode_width(sym);
            let fg = css(cell.fg, "#dcdcdc");
            let bgc = css(cell.bg, "transparent");
            let m = cell.modifier;
            let mut style = format!("color:{fg};background:{bgc}");
            if w > 1 {
                style.push_str(&format!(";width:{w}ch"));
            }
            if m.contains(Modifier::BOLD) {
                style.push_str(";font-weight:bold");
            }
            if m.contains(Modifier::ITALIC) {
                style.push_str(";font-style:italic");
            }
            if m.contains(Modifier::DIM) {
                style.push_str(";opacity:.6");
            }
            if m.contains(Modifier::UNDERLINED) {
                style.push_str(";text-decoration:underline");
            }
            if m.contains(Modifier::REVERSED) {
                style = format!("color:{};background:{}", css(cell.bg, "#1b1b1f"), css(cell.fg, "#dcdcdc"));
            }
            out.push_str(&format!("<span style=\"{style}\">{}</span>", esc(if sym.is_empty() { " " } else { sym })));
            x += w.max(1) as u16;
        }
        out.push('\n');
    }
    out.push_str("</pre></body></html>");
    out
}

fn unicode_width(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    s.width()
}
