//! What a document says, as text: a spreadsheet, a deck, a PDF, a Word file.
//!
//! "Summarise the Excel Rohan sent" should not need the app opened and scrolled. The Office
//! formats are zip files of XML, read here directly; a PDF's text comes from macOS's own PDFKit;
//! older Word and rich-text files go through `textutil`, which every Mac has. Nothing is installed
//! and nothing leaves the Mac in this step.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

/// The most text taken from one document: enough for a long report, not a data dump.
const MAX_CHARS: usize = 2_000_000;
/// Rows wider than this are cut: nobody summarises column 300.
/// And from one part of a file before it is cut to that: markup is several times its text.
const MAX_BYTES: usize = 64 << 20;
const MAX_COLUMNS: usize = 60;

const PLAIN: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "json", "log", "yaml", "yml", "xml", "toml", "ini", "sql", "html", "htm",
];
const TEXTUTIL: &[&str] = &["doc", "rtf", "rtfd", "odt", "webarchive", "wordml"];

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The text of the document at `path`, with sheets, slides and pages named.
pub fn read(path: &Path) -> Result<String> {
    if !path.is_file() {
        bail!("there is no file at {}", path.display());
    }
    let ext = extension(path);
    let text = match ext.as_str() {
        "xlsx" | "xlsm" => xlsx(path)?,
        "pptx" | "ppsx" => pptx(path)?,
        "docx" | "docm" => docx(path)?,
        "pdf" => pdf(path)?,
        e if TEXTUTIL.contains(&e) => textutil(path)?,
        e if PLAIN.contains(&e) => String::from_utf8_lossy(&up_to(std::fs::File::open(path)?, MAX_BYTES)?).into_owned(),
        "xls" | "ppt" | "key" | "numbers" | "pages" => bail!(
            "a .{ext} file cannot be read directly. Open it in its app and read the window with look what:\"read\", paging down for more."
        ),
        _ => {
            // Anything that is text reads as text, whatever it is called.
            let bytes = up_to(std::fs::File::open(path)?, MAX_BYTES)?;
            if bytes.iter().take(4_000).any(|b| *b == 0) {
                bail!("{} is not a kind of document that can be read as text", path.display());
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let text = text.trim();
    if text.is_empty() {
        bail!("{} has no text in it (a scanned PDF or a deck of pictures reads this way): open it and take a screenshot instead", path.display());
    }
    Ok(text.chars().take(MAX_CHARS).collect())
}

/// `part` (from 1) of `text` cut into pieces of `size` characters at line ends, and how many
/// pieces there are.
pub fn part(text: &str, size: usize, part: usize) -> (String, usize) {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut count = 0;
    for line in text.split_inclusive('\n') {
        let len = line.chars().count();
        if count > 0 && count + len > size {
            parts.push(std::mem::take(&mut current));
            count = 0;
        }
        if len > size {
            // One endless line (a minified file): cut it where it falls.
            let chars: Vec<char> = line.chars().collect();
            for piece in chars.chunks(size) {
                parts.push(piece.iter().collect());
            }
            continue;
        }
        current.push_str(line);
        count += len;
    }
    if !current.is_empty() {
        parts.push(current);
    }
    let total = parts.len().max(1);
    let index = part.clamp(1, total) - 1;
    (parts.into_iter().nth(index).unwrap_or_default(), total)
}

// ---- zip ------------------------------------------------------------------------------------

fn unzip() -> &'static str {
    if Path::new("/usr/bin/unzip").exists() {
        "/usr/bin/unzip"
    } else {
        "unzip"
    }
}

/// The names of the files inside a zip.
fn entries(zip: &Path) -> Result<Vec<String>> {
    let out = Command::new(unzip()).arg("-Z1").arg(zip).stdin(Stdio::null()).output().context("running unzip")?;
    if !out.status.success() {
        bail!("{} could not be opened (is it password-protected or still downloading?)", zip.display());
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect())
}

/// One file from inside a zip, or nothing when it is not there.
fn entry(zip: &Path, name: &str) -> Option<String> {
    // unzip reads [ ] * ? in a name as a pattern.
    let literal: String = name.chars().flat_map(|c| if "[]*?\\".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
    let mut unpacking = Command::new(unzip()).arg("-p").arg(zip).arg(literal).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let bytes = unpacking.stdout.take().and_then(|out| up_to(out, MAX_BYTES).ok());
    let whole = bytes.as_ref().is_some_and(|b| b.len() < MAX_BYTES);
    if !whole {
        let _ = unpacking.kill();
    }
    let ended_well = unpacking.wait().is_ok_and(|s| s.success());
    bytes.filter(|b| !b.is_empty() && (ended_well || !whole)).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The start of something that may have no end worth waiting for: a small file can unpack to
/// more than the memory holds, and a log can be that long to begin with.
fn up_to(from: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    from.take(limit as u64).read_to_end(&mut out)?;
    Ok(out)
}

/// The number at the end of `slide12.xml`, for putting slides and sheets in order.
fn number(name: &str) -> usize {
    let stem = name.rsplit('/').next().unwrap_or(name).trim_end_matches(".xml");
    let digits: String = stem.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    digits.parse().unwrap_or(0)
}

// ---- xml ------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Ev<'a> {
    /// A tag opening: its name, its attributes as written, and whether it closes itself.
    Open(&'a str, &'a str, bool),
    Close(&'a str),
    Text(String),
}

/// A document's tags and text in order. Enough XML for Office files: no DTDs, no namespaces
/// resolved (names keep their prefix).
fn events(xml: &str) -> Vec<Ev<'_>> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        if lt > 0 {
            out.push(Ev::Text(unescape(&rest[..lt])));
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|e| &rest[e + 3..]).unwrap_or("");
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>").unwrap_or(rest.len());
            out.push(Ev::Text(rest[9.min(end)..end].to_owned()));
            rest = rest.get(end + 3..).unwrap_or("");
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            out.push(Ev::Close(name.trim()));
            continue;
        }
        let (tag, closed) = match tag.strip_suffix('/') {
            Some(t) => (t, true),
            None => (tag, false),
        };
        let (name, attrs) = match tag.find(char::is_whitespace) {
            Some(i) => (&tag[..i], tag[i..].trim()),
            None => (tag, ""),
        };
        out.push(Ev::Open(name, attrs, closed));
    }
    out
}

fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|s| *s <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..semi];
        let ch = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of attribute `key` in a tag's attributes.
fn attr(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs;
    loop {
        let eq = rest.find('=')?;
        let name = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let end = after[1..].find(quote)?;
        if name == key {
            return Some(unescape(&after[1..1 + end]));
        }
        rest = &after[end + 2..];
    }
}

/// A name without its namespace prefix: `w:t` and `a:t` are both `t`.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Relationship ids and what they point at, from a `.rels` file.
fn rels(xml: &str) -> Vec<(String, String)> {
    events(xml)
        .iter()
        .filter_map(|e| match e {
            Ev::Open(name, attrs, _) if local(name) == "Relationship" => Some((attr(attrs, "Id")?, attr(attrs, "Target")?)),
            _ => None,
        })
        .collect()
}

/// `target` as written in the rels of a file in `base`, as a path inside the zip.
fn resolve(base: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_owned();
    }
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for piece in target.split('/') {
        match piece {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            p => parts.push(p),
        }
    }
    parts.join("/")
}

// ---- Excel ----------------------------------------------------------------------------------

fn xlsx(path: &Path) -> Result<String> {
    let names = entries(path)?;
    let strings = entry(path, "xl/sharedStrings.xml").map(|x| shared_strings(&x)).unwrap_or_default();
    let dates = entry(path, "xl/styles.xml").map(|x| date_styles(&x)).unwrap_or_default();
    let targets = entry(path, "xl/_rels/workbook.xml.rels").map(|x| rels(&x)).unwrap_or_default();
    // Sheets in the order of their tabs, by name; failing that, in the order of their files.
    let mut sheets: Vec<(String, String)> = entry(path, "xl/workbook.xml")
        .map(|x| {
            events(&x)
                .iter()
                .filter_map(|e| match e {
                    Ev::Open(name, attrs, _) if local(name) == "sheet" => {
                        let id = attr(attrs, "r:id")?;
                        let target = &targets.iter().find(|(i, _)| *i == id)?.1;
                        Some((attr(attrs, "name").unwrap_or_default(), resolve("xl", target)))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    sheets.retain(|(_, file)| names.contains(file));
    if sheets.is_empty() {
        let mut files: Vec<&String> = names.iter().filter(|n| n.starts_with("xl/worksheets/") && n.ends_with(".xml")).collect();
        files.sort_by_key(|n| number(n));
        sheets = files.into_iter().map(|f| (format!("Sheet {}", number(f)), f.clone())).collect();
    }
    if sheets.is_empty() {
        bail!("{} has no sheets that can be read", path.display());
    }
    let mut out = String::new();
    for (name, file) in sheets {
        let Some(xml) = entry(path, &file) else { continue };
        let rows = sheet_rows(&xml, &strings, &dates);
        out.push_str(&format!("Sheet \"{name}\" ({} rows):\n", rows.len()));
        for row in rows {
            out.push_str(&row);
            out.push('\n');
        }
        out.push('\n');
        if out.len() > MAX_CHARS * 2 {
            break;
        }
    }
    Ok(out)
}

/// The workbook's strings, which cells point into by number.
fn shared_strings(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let (mut in_t, mut phonetic) = (false, false);
    for ev in events(xml) {
        match ev {
            Ev::Open(name, _, closed) => match local(name) {
                "si" if closed => out.push(String::new()),
                "si" => current = Some(String::new()),
                // Reading aids for Japanese text repeat the cell in another script.
                "rPh" => phonetic = !closed,
                "t" => in_t = !closed,
                _ => {}
            },
            Ev::Close(name) => match local(name) {
                "si" => out.push(current.take().unwrap_or_default()),
                "rPh" => phonetic = false,
                "t" => in_t = false,
                _ => {}
            },
            Ev::Text(t) => {
                if in_t && !phonetic {
                    if let Some(c) = current.as_mut() {
                        c.push_str(&t);
                    }
                }
            }
        }
    }
    out
}

/// For each cell style in the workbook, whether it shows its number as a date or a time.
fn date_styles(xml: &str) -> Vec<bool> {
    let mut custom: Vec<(String, bool)> = Vec::new();
    let mut styles = Vec::new();
    let mut in_cell_xfs = false;
    for ev in events(xml) {
        match ev {
            Ev::Open(name, attrs, _) => match local(name) {
                "numFmt" => {
                    let code = attr(attrs, "formatCode").unwrap_or_default().to_lowercase();
                    // Text in quotes and colour names in brackets are not date letters.
                    let mut bare = String::new();
                    let (mut quoted, mut bracket) = (false, false);
                    for c in code.chars() {
                        match c {
                            '"' => quoted = !quoted,
                            '[' => bracket = true,
                            ']' => bracket = false,
                            c if !quoted && !bracket => bare.push(c),
                            _ => {}
                        }
                    }
                    let is_date = bare.contains(['y', 'd', 'h', 's']) || bare.contains("mm");
                    custom.push((attr(attrs, "numFmtId").unwrap_or_default(), is_date && !bare.contains("general")));
                }
                "cellXfs" => in_cell_xfs = true,
                "xf" if in_cell_xfs => {
                    let id = attr(attrs, "numFmtId").unwrap_or_default();
                    let built_in = id.parse::<u32>().map(|n| (14..=22).contains(&n) || (45..=47).contains(&n)).unwrap_or(false);
                    styles.push(built_in || custom.iter().any(|(i, d)| *i == id && *d));
                }
                _ => {}
            },
            Ev::Close(name) if local(name) == "cellXfs" => in_cell_xfs = false,
            _ => {}
        }
    }
    styles
}

/// Excel's day number as a date, with the time when there is one: 46357 is 2026-12-01.
fn serial_date(raw: &str) -> Option<String> {
    let n: f64 = raw.trim().parse().ok()?;
    if !(0.0..2_958_466.0).contains(&n) {
        return None;
    }
    let seconds = ((n.fract()) * 86_400.0).round() as i64;
    let time = chrono::NaiveTime::from_num_seconds_from_midnight_opt((seconds % 86_400) as u32, 0)?;
    if n < 1.0 {
        return Some(time.format("%H:%M").to_string());
    }
    let day = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.checked_add_signed(chrono::Duration::days(n.trunc() as i64))?;
    Some(if seconds == 0 { day.format("%Y-%m-%d").to_string() } else { format!("{} {}", day.format("%Y-%m-%d"), time.format("%H:%M")) })
}

/// A cell reference's column, from 0: `C7` is 2.
fn column(reference: &str) -> usize {
    reference.bytes().take_while(u8::is_ascii_alphabetic).fold(0usize, |n, b| n * 26 + (b.to_ascii_uppercase() - b'A') as usize + 1).saturating_sub(1)
}

/// A sheet's filled rows, each as `row number: a | b | c` with empty cells kept in place.
fn sheet_rows(xml: &str, strings: &[String], dates: &[bool]) -> Vec<String> {
    let mut rows = Vec::new();
    let mut cells: Vec<String> = Vec::new();
    let mut row_number = String::new();
    let (mut kind, mut col) = (String::new(), 0usize);
    let (mut in_v, mut in_t, mut in_cell, mut in_f, mut is_date) = (false, false, false, false, false);
    let (mut value, mut formula) = (String::new(), String::new());
    for ev in events(xml) {
        match ev {
            Ev::Open(name, attrs, closed) => match local(name) {
                "row" => {
                    cells.clear();
                    row_number = attr(attrs, "r").unwrap_or_default();
                }
                "c" if !closed => {
                    in_cell = true;
                    kind = attr(attrs, "t").unwrap_or_default();
                    col = attr(attrs, "r").map(|r| column(&r)).unwrap_or(cells.len());
                    is_date = attr(attrs, "s").and_then(|s| s.parse::<usize>().ok()).and_then(|i| dates.get(i)).copied().unwrap_or(false);
                    value.clear();
                    formula.clear();
                }
                "v" => in_v = !closed,
                "f" => in_f = !closed,
                "t" => in_t = !closed,
                _ => {}
            },
            Ev::Close(name) => match local(name) {
                "v" => in_v = false,
                "f" => in_f = false,
                "t" => in_t = false,
                "c" if in_cell => {
                    in_cell = false;
                    let shown = match kind.as_str() {
                        "s" => value.trim().parse::<usize>().ok().and_then(|i| strings.get(i)).cloned().unwrap_or_default(),
                        "b" => if value.trim() == "1" { "TRUE" } else { "FALSE" }.to_owned(),
                        // A formula nobody has calculated yet has only itself to show.
                        _ if value.trim().is_empty() && !formula.is_empty() => format!("={formula}"),
                        "" | "n" if is_date => serial_date(&value).unwrap_or_else(|| tidy_number(&value)),
                        _ => tidy_number(&value),
                    };
                    let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !shown.is_empty() && col < MAX_COLUMNS {
                        if cells.len() <= col {
                            cells.resize(col + 1, String::new());
                        }
                        cells[col] = shown;
                    }
                }
                "row" => {
                    if cells.iter().any(|c| !c.is_empty()) {
                        rows.push(format!("{row_number}: {}", cells.join(" | ")));
                    }
                    cells.clear();
                }
                _ => {}
            },
            Ev::Text(t) => {
                if in_cell && (in_v || in_t) {
                    value.push_str(&t);
                } else if in_cell && in_f {
                    formula.push_str(&t);
                }
            }
        }
    }
    rows
}

/// Excel stores 0.1 + 0.2 as 0.30000000000000004; nobody wants that read out.
fn tidy_number(raw: &str) -> String {
    let raw = raw.trim();
    if raw.len() < 15 || !raw.contains('.') {
        return raw.to_owned();
    }
    match raw.parse::<f64>() {
        Ok(n) => {
            let rounded = format!("{n:.10}");
            rounded.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
        Err(_) => raw.to_owned(),
    }
}

// ---- PowerPoint and Word ------------------------------------------------------------------

/// The paragraphs of a drawing or a Word body: text runs joined, one line per paragraph, table
/// cells of a row on one line.
fn paragraphs(xml: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut in_t = false;
    let mut in_row = 0usize;
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let end_paragraph = |line: &mut String, cell: &mut String, in_row: usize, out: &mut Vec<String>| {
        let text = line.split_whitespace().collect::<Vec<_>>().join(" ");
        line.clear();
        if text.is_empty() {
            return;
        }
        if in_row > 0 {
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(&text);
        } else {
            out.push(text);
        }
    };
    for ev in events(xml) {
        match ev {
            Ev::Open(name, _, closed) => match local(name) {
                "t" => in_t = !closed,
                "tab" => line.push(' '),
                "br" | "cr" => line.push(' '),
                "tr" if !closed => {
                    in_row += 1;
                    row.clear();
                }
                "tc" if !closed => cell.clear(),
                _ => {}
            },
            Ev::Close(name) => match local(name) {
                "t" => in_t = false,
                "p" => end_paragraph(&mut line, &mut cell, in_row, &mut out),
                "tc" => row.push(std::mem::take(&mut cell)),
                "tr" => {
                    in_row = in_row.saturating_sub(1);
                    if row.iter().any(|c| !c.is_empty()) {
                        out.push(row.join(" | "));
                    }
                    row.clear();
                }
                _ => {}
            },
            Ev::Text(t) => {
                if in_t {
                    line.push_str(&t);
                }
            }
        }
    }
    end_paragraph(&mut line, &mut cell, in_row, &mut out);
    out
}

fn pptx(path: &Path) -> Result<String> {
    let names = entries(path)?;
    let mut slides: Vec<&String> = names.iter().filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml")).collect();
    // Slide files are numbered in the order they were made; the presentation lists them in the
    // order they are shown.
    let order: Vec<String> = match (entry(path, "ppt/presentation.xml"), entry(path, "ppt/_rels/presentation.xml.rels")) {
        (Some(pres), Some(r)) => {
            let targets = rels(&r);
            events(&pres)
                .iter()
                .filter_map(|e| match e {
                    Ev::Open(name, attrs, _) if local(name) == "sldId" => {
                        let id = attr(attrs, "r:id")?;
                        Some(resolve("ppt", &targets.iter().find(|(i, _)| *i == id)?.1))
                    }
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    };
    slides.sort_by_key(|n| (order.iter().position(|o| o == *n).unwrap_or(usize::MAX), number(n)));
    if slides.is_empty() {
        bail!("{} has no slides that can be read", path.display());
    }
    let mut out = format!("{} slides\n\n", slides.len());
    for (i, file) in slides.iter().enumerate() {
        let Some(xml) = entry(path, file) else { continue };
        let lines = paragraphs(&xml);
        out.push_str(&format!("Slide {}:\n", i + 1));
        if lines.is_empty() {
            out.push_str("(no text: a picture or a chart)\n");
        }
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
        // Speaker notes say what the slide leaves out.
        let rel_file = format!("ppt/slides/_rels/{}.rels", file.rsplit('/').next().unwrap_or(""));
        let notes = entry(path, &rel_file)
            .and_then(|r| rels(&r).into_iter().find(|(_, t)| t.contains("notesSlide")))
            .and_then(|(_, target)| entry(path, &resolve("ppt/slides", &target)))
            .map(|x| paragraphs(&x))
            .unwrap_or_default();
        // The notes page repeats the slide number as its own paragraph.
        let notes: Vec<String> = notes.into_iter().filter(|n| n.parse::<u32>().is_err()).collect();
        if !notes.is_empty() {
            out.push_str(&format!("Notes: {}\n", notes.join(" ")));
        }
        out.push('\n');
    }
    Ok(out)
}

fn docx(path: &Path) -> Result<String> {
    let body = entry(path, "word/document.xml").ok_or_else(|| anyhow!("{} could not be opened as a Word file", path.display()))?;
    Ok(paragraphs(&body).join("\n"))
}

// ---- what macOS reads for us ------------------------------------------------------------------

/// PDFKit through the scripting bridge every Mac has: no helper to ship, nothing to install.
const PDF_SCRIPT: &str = r#"
function run(argv) {
  try { ObjC.import('PDFKit'); } catch (e) { ObjC.import('Quartz'); }
  var doc = $.PDFDocument.alloc.initWithURL($.NSURL.fileURLWithPath(argv[0]));
  if (!doc || doc.isNil()) { return 'WHISP-PDF-ERROR could not open'; }
  if (doc.isLocked) { return 'WHISP-PDF-ERROR locked'; }
  var out = [];
  var pages = doc.pageCount;
  var chars = 0;
  for (var i = 0; i < pages && chars < 2000000; i++) {
    var page = doc.pageAtIndex(i);
    var s = page.string;
    var text = (s && !s.isNil()) ? s.js : '';
    chars += text.length;
    out.push('Page ' + (i + 1) + ' of ' + pages + ':\n' + text);
  }
  return out.join('\n\n');
}
"#;

fn pdf(path: &Path) -> Result<String> {
    if !cfg!(target_os = "macos") {
        bail!("reading a PDF needs macOS");
    }
    let out = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", PDF_SCRIPT])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .context("running osascript")?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        bail!("the PDF could not be read: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    if let Some(why) = text.trim().strip_prefix("WHISP-PDF-ERROR ") {
        bail!("the PDF could not be read ({why}): open it in Preview and read the window instead");
    }
    // Pages with nothing on them but their heading mean a scan: pictures of text.
    let has_text = text.lines().any(|l| !l.trim().is_empty() && !l.starts_with("Page "));
    Ok(if has_text { text } else { String::new() })
}

fn textutil(path: &Path) -> Result<String> {
    if !cfg!(target_os = "macos") {
        bail!("reading a .{} file needs macOS", extension(path));
    }
    // -noload: a document from a mail must not fetch the pictures it names from the web.
    let out = Command::new("/usr/bin/textutil").args(["-noload", "-convert", "txt", "-stdout"]).arg(path).stdin(Stdio::null()).output().context("running textutil")?;
    if !out.status.success() {
        bail!("{} could not be read: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---- finding the file ---------------------------------------------------------------------------

/// Kinds of file worth offering when the user names a document loosely.
const DOCUMENTS: &[&str] = &["xlsx", "xlsm", "xls", "csv", "pptx", "ppt", "pdf", "docx", "doc", "txt", "md", "rtf", "key", "numbers", "pages"];

/// Files under `folders` whose name holds every word of `name`, newest first. `kind` narrows to
/// "excel", "powerpoint", "pdf" or "word".
pub fn find(name: &str, kind: &str, folders: &[PathBuf], limit: usize) -> Vec<PathBuf> {
    let words: Vec<String> = name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !["the", "a", "an", "file", "document", "doc", "my"].contains(w))
        .map(str::to_owned)
        .collect();
    let wanted: &[&str] = match kind.to_lowercase().as_str() {
        "excel" | "sheet" | "spreadsheet" => &["xlsx", "xlsm", "xls", "csv", "numbers"],
        "powerpoint" | "ppt" | "deck" | "slides" | "presentation" => &["pptx", "ppsx", "ppt", "key"],
        "pdf" => &["pdf"],
        "word" => &["docx", "docm", "doc", "rtf", "pages"],
        _ => DOCUMENTS,
    };
    let mut hits: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for folder in folders {
        walk(folder, 0, &mut |path| {
            let ext = extension(path);
            let file = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            // Office leaves a lock file beside an open document.
            if file.starts_with("~$") || !wanted.contains(&ext.as_str()) || !words.iter().all(|w| file.contains(w)) {
                return;
            }
            let when = path.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            hits.push((when, path.to_owned()));
        });
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    hits.dedup_by(|a, b| a.1 == b.1);
    hits.into_iter().take(limit).map(|(_, p)| p).collect()
}

fn walk(dir: &Path, depth: usize, each: &mut dyn FnMut(&Path)) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for item in read.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        match item.file_type() {
            Ok(t) if t.is_dir() => {
                // Code folders and app bundles hold thousands of files and none the user means.
                let skip = ["node_modules", "target", "Library", "venv", "build", "dist"].contains(&name.as_str()) || name.ends_with(".app") || name.ends_with(".photoslibrary");
                if depth < 4 && !skip {
                    walk(&path, depth + 1, each);
                }
            }
            Ok(t) if t.is_file() => each(&path),
            _ => {}
        }
    }
}

/// The file shown in the window in front, when its app says which it is.
pub fn front_document() -> Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        bail!("finding the open document needs macOS");
    }
    let script = "tell application \"System Events\" to get value of attribute \"AXDocument\" of front window of (first application process whose frontmost is true)";
    let out = Command::new("/usr/bin/osascript").args(["-e", script]).stdin(Stdio::null()).output().context("running osascript")?;
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let Some(path) = url.strip_prefix("file://") else {
        bail!("the window in front does not say which file it shows (a file kept only in the cloud reads this way). Name the file, or read the window with look what:\"read\".");
    };
    Ok(PathBuf::from(percent_decode(path.strip_prefix("localhost").unwrap_or(path))))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("whisp-docs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Zips `files` (path inside the zip, content) into `zip`.
    fn make_zip(zip: &Path, files: &[(&str, &str)]) {
        let stage = zip.with_extension("stage");
        let _ = std::fs::remove_dir_all(&stage);
        for (name, content) in files {
            let path = stage.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let done = Command::new("zip").arg("-qr").arg(zip).arg(".").current_dir(&stage).status().unwrap();
        assert!(done.success());
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_part_that_unpacks_to_more_than_fits_is_cut() {
        let d = dir("cut");
        let file = d.join("small.docx");
        make_zip(&file, &[("word/document.xml", &"a".repeat(MAX_BYTES + 1000)), ("word/styles.xml", "<b/>")]);
        assert!(std::fs::metadata(&file).unwrap().len() < 1 << 20);
        assert_eq!(entry(&file, "word/document.xml").unwrap().len(), MAX_BYTES);
        assert_eq!(entry(&file, "word/styles.xml").as_deref(), Some("<b/>"));
        assert_eq!(entry(&file, "word/other.xml"), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn rich_text_is_read_without_what_it_links_to() {
        let d = dir("rtf");
        let file = d.join("note.rtf");
        std::fs::write(&file, "{\\rtf1\\ansi Quarterly plan}").unwrap();
        assert_eq!(read(&file).unwrap(), "Quarterly plan");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn tags_attributes_and_escapes_are_read() {
        let ev = events("<?xml version=\"1.0\"?><a x=\"1 &amp; 2\" r:id='rId3'><b/>Tom &amp; Jerry &#8212; &lt;ok&gt;</a>");
        assert_eq!(ev[0], Ev::Open("a", "x=\"1 &amp; 2\" r:id='rId3'", false));
        assert_eq!(ev[1], Ev::Open("b", "", true));
        assert_eq!(ev[2], Ev::Text("Tom & Jerry — <ok>".into()));
        assert_eq!(ev[3], Ev::Close("a"));
        assert_eq!(attr("x=\"1 &amp; 2\" r:id='rId3'", "r:id").as_deref(), Some("rId3"));
        assert_eq!(attr("x=\"1 &amp; 2\"", "x").as_deref(), Some("1 & 2"));
        assert_eq!(attr("x=\"1\"", "y"), None);
        assert_eq!(column("A1"), 0);
        assert_eq!(column("C7"), 2);
        assert_eq!(column("AA10"), 26);
        assert_eq!(resolve("ppt/slides", "../notesSlides/notesSlide2.xml"), "ppt/notesSlides/notesSlide2.xml");
        assert_eq!(resolve("xl", "worksheets/sheet1.xml"), "xl/worksheets/sheet1.xml");
        assert_eq!(percent_decode("/Users/a/Q3%20plan.xlsx"), "/Users/a/Q3 plan.xlsx");
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_workbook_reads_as_named_sheets_of_rows() {
        let d = dir("xlsx");
        let file = d.join("Brokerage Q3.xlsx");
        make_zip(
            &file,
            &[
                ("xl/workbook.xml", r#"<workbook xmlns:r="x"><sheets><sheet name="Summary" sheetId="1" r:id="rId2"/><sheet name="Raw &amp; notes" sheetId="2" r:id="rId1"/></sheets></workbook>"#),
                ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="t" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="t" Target="worksheets/sheet2.xml"/></Relationships>"#),
                ("xl/styles.xml", r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="dd\-mmm\-yy"/><numFmt numFmtId="165" formatCode="[Red]#,##0.00 &quot;days&quot;"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="14"/></cellXfs></styleSheet>"#),
                ("xl/sharedStrings.xml", r#"<sst><si><t>Segment</t></si><si><r><t>Broker</t></r><r><t xml:space="preserve">age</t></r></si><si><t>Equity</t></si></sst>"#),
                ("xl/worksheets/sheet1.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>raw</t></is></c></row></sheetData></worksheet>"#),
                (
                    "xl/worksheets/sheet2.xml",
                    r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><f>1+1</f><v>0.30000000000000004</v></c><c r="D2" t="b"><v>1</v></c></row><row r="3"><c r="A3" s="4"/></row><row r="4"><c r="A4" s="1"><v>46357</v></c><c r="B4" s="2"><v>46357</v></c><c r="C4" s="3"><v>46357.75</v></c><c r="D4"><f>SUM(B1:B2)</f></c></row></sheetData></worksheet>"#,
                ),
            ],
        );
        let text = read(&file).unwrap();
        // Tab order, not file order; formulas show their value; empty cells keep columns in place.
        assert_eq!(text, "Sheet \"Summary\" (3 rows):\n1: Segment | Brokerage\n2: Equity | 0.3 |  | TRUE\n4: 2026-12-01 | 46357 | 2026-12-01 18:00 | =SUM(B1:B2)\n\nSheet \"Raw & notes\" (1 rows):\n1: raw");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_deck_reads_slide_by_slide_in_shown_order_with_its_notes() {
        let d = dir("pptx");
        let file = d.join("deck.pptx");
        make_zip(
            &file,
            &[
                ("ppt/presentation.xml", r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#),
                ("ppt/_rels/presentation.xml.rels", r#"<Relationships><Relationship Id="rId2" Target="slides/slide1.xml"/><Relationship Id="rId3" Target="slides/slide2.xml"/></Relationships>"#),
                ("ppt/slides/slide1.xml", r#"<p:sld><a:p><a:r><a:t>Second </a:t></a:r><a:r><a:t>slide</a:t></a:r></a:p><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>Fee</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>0.03%</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></p:sld>"#),
                ("ppt/slides/slide2.xml", r#"<p:sld><a:p><a:r><a:t>Title first</a:t></a:r></a:p></p:sld>"#),
                ("ppt/slides/_rels/slide2.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#),
                ("ppt/notesSlides/notesSlide1.xml", r#"<p:notes><a:p><a:r><a:t>Say hello.</a:t></a:r></a:p><a:p><a:fld><a:t>1</a:t></a:fld></a:p></p:notes>"#),
            ],
        );
        let text = read(&file).unwrap();
        assert_eq!(text, "2 slides\n\nSlide 1:\nTitle first\nNotes: Say hello.\n\nSlide 2:\nSecond slide\nFee | 0.03%");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_word_file_reads_as_its_paragraphs() {
        let d = dir("docx");
        let file = d.join("note.docx");
        make_zip(&file, &[("word/document.xml", r#"<w:document><w:body><w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:tab/><w:t>there</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>Bye</w:t></w:r></w:p></w:body></w:document>"#)]);
        assert_eq!(read(&file).unwrap(), "Hello there\nBye");
        std::fs::write(d.join("plain.csv"), "a,b\n1,2\n").unwrap();
        assert_eq!(read(&d.join("plain.csv")).unwrap(), "a,b\n1,2");
        std::fs::write(d.join("blob.bin"), [0u8, 1, 2]).unwrap();
        assert!(read(&d.join("blob.bin")).is_err());
        assert!(read(&d.join("missing.pdf")).unwrap_err().to_string().contains("no file"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_long_document_comes_in_parts_cut_at_line_ends() {
        let text = "one\ntwo\nthree\nfour\n";
        assert_eq!(part(text, 8, 1), ("one\ntwo\n".into(), 3));
        assert_eq!(part(text, 8, 2), ("three\n".into(), 3));
        assert_eq!(part(text, 8, 9), ("four\n".into(), 3));
        assert_eq!(part(text, 100, 1), (text.into(), 1));
        assert_eq!(part("abcdefghij", 4, 3), ("ij".into(), 3));
    }

    #[test]
    fn a_document_is_found_by_the_words_in_its_name_newest_first() {
        let d = dir("find");
        std::fs::create_dir_all(d.join("Downloads/old")).unwrap();
        std::fs::create_dir_all(d.join("Downloads/node_modules")).unwrap();
        std::fs::write(d.join("Downloads/holiday.pdf"), "x").unwrap();
        std::fs::write(d.join("Downloads/old/Brokerage plan 2025.xlsx"), "x").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(d.join("Downloads/brokerage-plan.pdf"), "x").unwrap();
        std::fs::write(d.join("Downloads/~$brokerage plan.xlsx"), "x").unwrap();
        std::fs::write(d.join("Downloads/node_modules/brokerage plan.pdf"), "x").unwrap();
        let roots = [d.join("Downloads")];
        let names = |hits: Vec<PathBuf>| hits.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(find("the Brokerage plan", "", &roots, 8)), ["brokerage-plan.pdf", "Brokerage plan 2025.xlsx"]);
        assert_eq!(names(find("brokerage", "excel", &roots, 8)), ["Brokerage plan 2025.xlsx"]);
        // No name: the newest of that kind.
        assert_eq!(names(find("", "pdf", &roots, 1)), ["brokerage-plan.pdf"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
