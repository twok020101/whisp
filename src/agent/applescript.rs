//! What a script for `osascript` does: the commands, addresses and page code inside it, taken
//! out for the rules in `policy.rs`.

/// A script with its comments gone and its spaces single, so that `do   shell script` reads as
/// what it is. Texts between quotes stay as they are.
pub fn tidy(source: &str, js: bool) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if quotes(js).contains(&c) || (!js && c == '|') {
            // A name between bars can hold anything too.
            let end = (i + 1..chars.len()).scan(false, |skip, at| {
                let d = chars[at];
                let done = !*skip && (d == c || (c == '|' && d == '\n'));
                *skip = d == '\\' && !*skip && c != '|';
                Some((at, done))
            });
            let end = end.into_iter().find(|(_, done)| *done).map_or(chars.len(), |(at, _)| at + 1);
            out.extend(&chars[i..end]);
            i = end;
        } else if !js && c == '(' && next == Some('*') {
            let mut deep = 0;
            while i < chars.len() {
                match (chars[i], chars.get(i + 1)) {
                    ('(', Some('*')) => {
                        deep += 1;
                        i += 1;
                    }
                    ('*', Some(')')) => {
                        deep -= 1;
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
                if deep == 0 {
                    break;
                }
            }
            out.push(' ');
        } else if !js && (c == '#' || (c == '-' && next == Some('-'))) {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '\u{ac}' {
            // The line goes on after `¬`.
            i += 1;
            while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                i += 1;
            }
            out.push(' ');
        } else if c.is_whitespace() {
            let line = c == '\n' || c == '\r';
            if line {
                out.push('\n');
            } else if !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    // One space, also where a comment stood between two.
    let mut single = String::new();
    let mut quote = None;
    let mut skip = false;
    for c in out.chars() {
        match quote {
            Some(q) => {
                if !skip && c == q {
                    quote = None;
                }
                skip = c == '\\' && !skip;
            }
            None if quotes(js).contains(&c) => quote = Some(c),
            None if c == ' ' && single.ends_with(' ') => continue,
            None => {}
        }
        single.push(c);
    }
    single
}

/// Could this be JavaScript for Automation?
pub fn looks_js(source: &str) -> bool {
    ["Application", "ObjC", "$.", "$(", "eval", "Library(", "=>", "function", "var ", "const ", "let ", "doShellScript", "this.", "this[", "This["].iter().any(|w| source.contains(w))
}

/// The script with a space for every byte between quotes, so that words in it are commands.
pub fn bare(tidy: &str, js: bool) -> String {
    let mut out = String::with_capacity(tidy.len());
    let mut quote = None;
    let mut skip = false;
    for c in tidy.chars() {
        match quote {
            Some(q) => {
                if !skip && c == q {
                    quote = None;
                    out.push(c);
                } else {
                    out.extend(std::iter::repeat_n(' ', c.len_utf8()));
                }
                skip = c == '\\' && !skip;
            }
            None => {
                if quotes(js).contains(&c) || (!js && c == '|') {
                    quote = Some(c);
                }
                out.push(c);
            }
        }
    }
    out
}

pub fn quotes(js: bool) -> &'static [char] {
    if js {
        &['"', '\'', '`']
    } else {
        &['"']
    }
}

/// A text put together in a script.
#[derive(Debug, PartialEq, Eq)]
pub struct Built {
    /// The texts in it, with `$x` for each part that is only known when the script runs.
    pub text: String,
    pub filled: bool,
    /// Such a part is not `quoted form of` something: it can hold anything.
    pub loose: bool,
}

/// The texts handed to `word` (in lower case) wherever the script uses it.
pub fn given_to(tidy: &str, word: &str, js: bool) -> Vec<Built> {
    let lower = bare(tidy, js).to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(word).map(|a| a + from) {
        from = at + word.len();
        let before = lower[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = lower[from..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before && after {
            out.push(built(&tidy[from..], js));
        }
    }
    out
}

/// Reads `"text" & quoted form of x & …`, or the same with `+` in JavaScript.
fn built(text: &str, js: bool) -> Built {
    let mut b = Built { text: String::new(), filled: false, loose: false };
    let glue = if js { '+' } else { '&' };
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '(', ')']);
        match rest.chars().next().filter(|c| quotes(js).contains(c)) {
            Some(q) => {
                let (literal, after) = literal(&rest[1..], q);
                // `${x}` in a JavaScript text.
                if q == '`' && literal.contains("${") {
                    b.filled = true;
                    b.loose = true;
                }
                b.text.push_str(&literal);
                rest = after;
            }
            None => {
                b.filled = true;
                b.loose |= !rest.to_ascii_lowercase().starts_with("quoted form of ");
                b.text.push_str("$x");
                let mut quote = None;
                let end = rest.char_indices().find(|(_, c)| {
                    match quote {
                        Some(q) if *c == q => quote = None,
                        Some(_) => {}
                        None if quotes(js).contains(c) => quote = Some(*c),
                        None => return *c == glue || matches!(c, '\n' | ';'),
                    }
                    false
                });
                rest = end.map_or("", |(at, _)| &rest[at..]);
            }
        }
        let after = rest.trim_start_matches([' ', ')']);
        match after.strip_prefix(glue) {
            Some(more) => rest = more,
            None => return b,
        }
    }
}

/// The text up to the closing quote, escapes undone, and what follows it.
fn literal(text: &str, quote: char) -> (String, &str) {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('n' | 'r') => out.push('\n'),
                Some('t') => out.push(' '),
                Some(c) => out.push(c),
                None => {}
            },
            c if c == quote => return (out, &text[at + c.len_utf8()..]),
            c => out.push(c),
        }
    }
    (out, "")
}

/// The texts between quotes, and whether something is added to the end of each.
pub fn texts(tidy: &str, js: bool) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut rest = tidy;
    while let Some(at) = rest.find(|c| quotes(js).contains(&c)) {
        let quote = rest[at..].chars().next().unwrap_or('"');
        let (text, after) = literal(&rest[at + 1..], quote);
        rest = after;
        let added = rest.trim_start_matches([' ', ')']).starts_with(if js { '+' } else { '&' });
        if !text.trim().is_empty() {
            out.push((text, added));
        }
    }
    out
}

/// Code for a web page that only reads what the page shows.
pub fn reads_page(code: &str) -> bool {
    const ACTS: &[&str] = &[
        "fetch", "xmlhttp", "beacon", "image", "import", "eval", "cookie", "storage", "indexeddb", "open(", "websocket", "eventsource", "click", "submit", "append", "insert", "write", ".src", "atob", "navigator",
        "settimeout", "setinterval", "postmessage", "worker", "dispatch", "attribute", "constructor", "history", "credential", "clipboard", "assign(", "replace(", "reload", "new ", "function(", "['", "[\"", "[`", "`", "\\", "password", "exec",
        "remove", "webkit", "chrome.", "apply(", "call(", "bind(", "reflect", "defineproperty", "location=", "location =",
    ];
    let lower = code.to_lowercase();
    if ACTS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    // `x = …` changes something, unless it only names a value.
    let code = ["===", "!==", "==", "!=", "<=", ">=", "=>"].iter().fold(lower, |c, o| c.replace(o, " "));
    let mut before = "";
    for part in code.split_inclusive('=') {
        let Some(part) = part.strip_suffix('=') else { break };
        before = part.rsplit([';', '\n', '{', ',', '(']).next().unwrap_or(before).trim();
        if !["var ", "let ", "const "].iter().any(|k| before.starts_with(k) && !before.contains(['.', '['])) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(text: &str, filled: bool, loose: bool) -> Built {
        Built { text: text.into(), filled, loose }
    }

    #[test]
    fn comments_and_spaces_hide_nothing() {
        assert_eq!(tidy("do   shell (* \" *) \t script \"a  b\" -- x\nbeep", false), "do shell script \"a  b\" \nbeep");
        assert_eq!(tidy("do shell \u{ac}\n   script \"x -- y\"", false), "do shell script \"x -- y\"");
        assert_eq!(tidy("set |a\"b| to 1 # c", false), "set |a\"b| to 1 ");
        assert_eq!(tidy("a(* (* x *) y *)b", false), "a b");
        assert_eq!(tidy("a.b('it\\'s  // x')", true), "a.b('it\\'s  // x')");
        for wild in ["\"", "(*", "|", "\u{ac}", "'\\", "(* (* *)"] {
            tidy(wild, false);
            tidy(wild, true);
        }
    }

    #[test]
    fn the_texts_given_to_a_command_are_put_together() {
        let sh = |s: &str| given_to(&tidy(s, false), "do shell script", false);
        assert_eq!(sh("do shell script \"ls \\\"a\\\"\""), [b("ls \"a\"", false, false)]);
        assert_eq!(sh("Do Shell Script (\"ls \" & quoted form of POSIX path of f & \" | wc\")"), [b("ls $x | wc", true, false)]);
        assert_eq!(sh("do shell script \"ls \" & x\nbeep"), [b("ls $x", true, true)]);
        assert_eq!(sh("do shell script cmd"), [b("$x", true, true)]);
        assert_eq!(sh("set a to do shell script \"id\"\ndo shell script \"ls\" with altering line endings").len(), 2);
        assert_eq!(given_to("app.doShellScript('ls ' + x)", "doshellscript", true), [b("ls $x", true, true)]);
        assert_eq!(given_to("app.doShellScript(`ls ${x}`)", "doshellscript", true), [b("ls ${x}", true, true)]);
        assert!(sh("undo shell scripts \"x\"").is_empty());
    }

    #[test]
    fn texts_know_when_something_is_added() {
        assert_eq!(texts("open location \"https://a.b/?q=\" & x & \"c\"", false), [("https://a.b/?q=".into(), true), ("c".into(), false)]);
        assert_eq!(texts("f(\"it's\", 'b' + c)", true), [("it's".into(), false), ("b".into(), true)]);
    }

    #[test]
    fn page_code_that_only_reads_is_told_from_the_rest() {
        for reads in ["document.title", "document.body.innerText", "window.getSelection().toString()", "location.href", "var a = document.title; a", "document.querySelector('h1').innerText.length == 3"] {
            assert!(reads_page(reads), "{reads}");
        }
        for acts in ["fetch('https://x.example?'+document.title)", "document.cookie", "document.forms[0].submit()", "document.title = 'x'", "window['fe'+'tch']('x')", "a.b.src='x'", "document.querySelector('button').click()", "location='https://x.example'", "new Image()"] {
            assert!(!reads_page(acts), "{acts}");
        }
    }
}
