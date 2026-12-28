//! A shell command line taken apart the way a shell would, for the safety rules in `policy.rs`.
//!
//! It runs nothing and fills in nothing. It finds every command in the line, also the ones inside
//! `$( )`, backticks, `<( )`, brackets and here-documents, with quotes and backslashes undone, and
//! says where each one writes. What it can't be sure about it says so (`Line::odd`), and the rules
//! then ask.

/// A word of a command, quotes and backslashes undone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Word {
    pub text: String,
    /// Part of it is only known when the line runs: `$x`, `$(…)`, backticks.
    pub filled: bool,
    /// It stands for whatever files it fits: `*`, `?`, `[ab]`, `{a,b}` outside quotes.
    pub pattern: bool,
}

/// One command of a line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Command {
    pub words: Vec<Word>,
    /// Files its output goes to (`>`, `>>`, `&>`).
    pub writes: Vec<Word>,
    /// Files it reads as input (`<`).
    pub reads: Vec<Word>,
    /// Text it is given as input (`<<EOF`, `<<<`).
    pub input: Option<String>,
    /// It gets the output of the command before it.
    pub piped: bool,
    /// As written, for a question to the user.
    pub raw: String,
    doc: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub commands: Vec<Command>,
    /// Part of it could not be read with certainty (a quote that never ends, rare syntax).
    pub odd: bool,
}

/// Takes a command line apart.
pub fn read(text: &str) -> Line {
    let mut r = Reader { chars: text.chars().collect(), ..Reader::default() };
    r.commands(None);
    // A here-document whose text never came.
    r.odd |= !r.waiting.is_empty();
    let docs = std::mem::take(&mut r.docs);
    for c in &mut r.out {
        if let Some(text) = c.doc.take().and_then(|d| docs.get(d)) {
            c.input = Some(text.clone());
        }
    }
    Line { commands: r.out, odd: r.odd }
}

/// Where the next word belongs.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Word,
    Write,
    Read,
    Text,
    /// The word that ends a here-document; `true` when tabs before it are ignored (`<<-`).
    Doc(bool),
}

struct Waiting {
    doc: usize,
    end: String,
    tabs: bool,
    /// The shell fills in `$( )` in its text.
    fills: bool,
}

#[derive(Default)]
struct Reader {
    chars: Vec<char>,
    i: usize,
    out: Vec<Command>,
    odd: bool,
    waiting: Vec<Waiting>,
    docs: Vec<String>,
    /// How deep inside `$( )` and brackets.
    depth: usize,
    /// A `case` came by: its patterns end in a bracket that was never opened.
    cases: bool,
}

/// Deeper than this nobody writes by hand.
const DEEPEST: usize = 24;

/// The word and the command being put together.
struct Open {
    cmd: Command,
    word: Option<Word>,
    /// The word had quotes: an empty one still counts.
    quoted: bool,
    next: Next,
    start: usize,
}

impl Reader {
    fn at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.i + ahead).copied()
    }

    /// Reads commands to the end of the text, or to the bracket that closes this part.
    fn commands(&mut self, until: Option<char>) {
        self.depth += 1;
        if self.depth > DEEPEST {
            self.odd = true;
            self.i = self.chars.len();
            self.depth -= 1;
            return;
        }
        let mut o = Open { cmd: Command::default(), word: None, quoted: false, next: Next::Word, start: self.i };
        loop {
            let Some(c) = self.at(0) else {
                self.odd |= until.is_some();
                break;
            };
            if Some(c) == until {
                self.end_command(&mut o, false);
                self.i += 1;
                self.depth -= 1;
                return;
            }
            match c {
                '\n' => {
                    self.end_command(&mut o, false);
                    self.i += 1;
                    self.here_documents();
                    o.start = self.i;
                }
                c if c.is_whitespace() => {
                    self.end_word(&mut o);
                    self.i += 1;
                }
                '#' if o.word.is_none() => {
                    while self.at(0).is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                ';' => {
                    self.end_command(&mut o, false);
                    self.i += 1;
                    o.start = self.i;
                }
                '&' if self.at(1) == Some('>') => {
                    self.end_word(&mut o);
                    self.i += if self.at(2) == Some('>') { 3 } else { 2 };
                    self.over();
                    o.next = Next::Write;
                }
                '&' => {
                    self.end_command(&mut o, false);
                    self.i += if self.at(1) == Some('&') { 2 } else { 1 };
                    o.start = self.i;
                }
                '|' => {
                    let or = self.at(1) == Some('|');
                    self.end_command(&mut o, !or);
                    self.i += if or || self.at(1) == Some('&') { 2 } else { 1 };
                    o.start = self.i;
                }
                '(' if o.word.is_none() => {
                    // A group in brackets; what is piped in goes to its first command.
                    let piped = o.cmd.piped;
                    self.end_command(&mut o, false);
                    self.i += 1;
                    let first = self.out.len();
                    self.commands(Some(')'));
                    if let Some(c) = self.out.get_mut(first) {
                        c.piped |= piped;
                    }
                    o.start = self.i;
                }
                '(' if self.at(1) == Some(')') => {
                    // `name() { … }`: the body is read like any other commands.
                    o = Open { cmd: Command::default(), word: None, quoted: false, next: Next::Word, start: self.i + 2 };
                    self.i += 2;
                }
                '(' => {
                    // zsh's `*(.)` and the like.
                    self.odd = true;
                    self.i += 1;
                }
                ')' => {
                    // The end of a pattern in `case … in x)`.
                    self.cases |= o.cmd.words.first().is_some_and(|w| w.text == "case");
                    if !self.cases {
                        self.odd = true;
                        self.end_command(&mut o, false);
                    }
                    o = Open { cmd: Command::default(), word: None, quoted: false, next: Next::Word, start: self.i + 1 };
                    self.i += 1;
                }
                '<' if self.at(1) == Some('(') => self.process(&mut o),
                '>' if self.at(1) == Some('(') => self.process(&mut o),
                '<' => {
                    self.end_number_or_word(&mut o);
                    let (len, next) = match (self.at(1), self.at(2)) {
                        (Some('<'), Some('<')) => (3, Next::Text),
                        (Some('<'), Some('-')) => (3, Next::Doc(true)),
                        (Some('<'), _) => (2, Next::Doc(false)),
                        (Some('>'), _) => (2, Next::Write),
                        (Some('&'), _) => (2, Next::Read),
                        _ => (1, Next::Read),
                    };
                    self.i += len;
                    o.next = next;
                }
                '>' => {
                    self.end_number_or_word(&mut o);
                    self.i += if self.at(1) == Some('>') { 2 } else { 1 };
                    self.over();
                    if self.at(0) == Some('&') {
                        self.i += 1;
                        self.over();
                        // `>&2`, `2>&1`, `>&-`: to another output, not to a file.
                        if self.at(0).is_some_and(|c| c.is_ascii_digit() || c == '-') {
                            while self.at(0).is_some_and(|c| c.is_ascii_digit() || c == '-') {
                                self.i += 1;
                            }
                            continue;
                        }
                    }
                    o.next = Next::Write;
                }
                _ => {
                    let quoted = matches!(c, '\'' | '"') || (c == '$' && matches!(self.at(1), Some('\'' | '"')));
                    o.quoted |= quoted;
                    let mut word = o.word.take().unwrap_or_default();
                    self.piece(&mut word);
                    o.word = Some(word);
                }
            }
        }
        self.end_command(&mut o, false);
        self.depth -= 1;
    }

    /// `>|` and `>!`: write over what is there.
    fn over(&mut self) {
        if matches!(self.at(0), Some('|' | '!')) {
            self.i += 1;
        }
    }

    fn end_word(&mut self, o: &mut Open) {
        let quoted = std::mem::take(&mut o.quoted);
        let Some(word) = o.word.take() else { return };
        match std::mem::replace(&mut o.next, Next::Word) {
            Next::Word => o.cmd.words.push(word),
            Next::Write => o.cmd.writes.push(word),
            Next::Read => o.cmd.reads.push(word),
            Next::Text => {
                self.odd |= word.filled;
                o.cmd.input = Some(word.text);
            }
            Next::Doc(tabs) => {
                let doc = self.docs.len();
                self.docs.push(String::new());
                o.cmd.doc = Some(doc);
                self.waiting.push(Waiting { doc, end: word.text, tabs, fills: !quoted });
            }
        }
    }

    /// The `2` in `2>file` is no word of the command.
    fn end_number_or_word(&mut self, o: &mut Open) {
        let number = o.next == Next::Word && !o.quoted && o.word.as_ref().is_some_and(|w| !w.text.is_empty() && w.text.chars().all(|c| c.is_ascii_digit()));
        if number {
            o.word = None;
        }
        self.end_word(o);
    }

    fn end_command(&mut self, o: &mut Open, pipes: bool) {
        self.end_word(o);
        let mut cmd = std::mem::take(&mut o.cmd);
        // `>` with nothing after it.
        self.odd |= std::mem::replace(&mut o.next, Next::Word) != Next::Word;
        o.cmd.piped = pipes;
        if cmd.words.is_empty() && cmd.writes.is_empty() && cmd.reads.is_empty() && cmd.input.is_none() && cmd.doc.is_none() {
            return;
        }
        let end = self.i.min(self.chars.len());
        cmd.raw = self.chars[o.start.min(end)..end].iter().collect::<String>().trim().to_owned();
        self.out.push(cmd);
    }

    /// `<( … )` and `>( … )`: a command standing in for a file.
    fn process(&mut self, o: &mut Open) {
        self.i += 2;
        self.commands(Some(')'));
        let word = o.word.get_or_insert_with(Word::default);
        word.filled = true;
        word.text.push('$');
    }

    /// One piece of a word: a quoted part, something the shell fills in, or a plain character.
    fn piece(&mut self, word: &mut Word) {
        let Some(c) = self.at(0) else { return };
        match c {
            '\'' => {
                self.i += 1;
                loop {
                    match self.at(0) {
                        Some('\'') => break,
                        Some(c) => word.text.push(c),
                        None => {
                            self.odd = true;
                            return;
                        }
                    }
                    self.i += 1;
                }
                self.i += 1;
            }
            '"' => {
                self.i += 1;
                self.double(word, true);
            }
            '\\' => {
                match self.at(1) {
                    Some('\n') | None => {}
                    Some(c) => word.text.push(c),
                }
                self.i += 2;
            }
            '$' => self.dollar(word),
            '`' => self.backticks(word),
            '*' | '?' | '[' => {
                word.pattern = true;
                word.text.push(c);
                self.i += 1;
            }
            '{' => {
                // `{a,b}` and `{1..3}` stand for several words; `{}` and `{` alone do not.
                let inside: String = self.chars[self.i + 1..].iter().take_while(|c| **c != '}' && !c.is_whitespace()).collect();
                word.pattern |= inside.contains(',') || inside.contains("..");
                word.text.push(c);
                self.i += 1;
            }
            _ => {
                word.text.push(c);
                self.i += 1;
            }
        }
    }

    /// Text in which only `$`, backticks and backslashes mean something: inside double quotes
    /// (`quoted`, up to the closing one) or a whole here-document.
    fn double(&mut self, word: &mut Word, quoted: bool) {
        loop {
            match self.at(0) {
                None => {
                    self.odd |= quoted;
                    return;
                }
                Some('"') if quoted => {
                    self.i += 1;
                    return;
                }
                Some('\\') => {
                    match self.at(1) {
                        Some('\n') => {}
                        Some(c @ ('$' | '`' | '"' | '\\')) => word.text.push(c),
                        Some(c) => {
                            word.text.push('\\');
                            word.text.push(c);
                        }
                        None => word.text.push('\\'),
                    }
                    self.i += 2;
                }
                // Here `$'` is a dollar and a quote.
                Some('$') if matches!(self.at(1), Some('\'' | '"')) => {
                    word.text.push('$');
                    self.i += 1;
                }
                Some('$') => self.dollar(word),
                Some('`') => self.backticks(word),
                Some(c) => {
                    word.text.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn dollar(&mut self, word: &mut Word) {
        match self.at(1) {
            Some('(') if self.at(2) == Some('(') => {
                // Arithmetic: only what it fills in matters.
                let from = self.i + 3;
                let mut deep = 2;
                self.i += 3;
                while deep > 0 {
                    match self.at(0) {
                        Some('(') => deep += 1,
                        Some(')') => deep -= 1,
                        Some(_) => {}
                        None => {
                            self.odd = true;
                            break;
                        }
                    }
                    self.i += 1;
                }
                let text: String = self.chars[from.min(self.chars.len())..self.i.saturating_sub(2).max(from).min(self.chars.len())].iter().collect();
                self.fills(&text);
                word.filled = true;
                word.text.push('$');
            }
            Some('(') => {
                self.i += 2;
                self.commands(Some(')'));
                word.filled = true;
                word.text.push('$');
            }
            Some('{') => {
                let from = self.i + 2;
                let mut deep = 1;
                self.i += 2;
                while deep > 0 {
                    match self.at(0) {
                        Some('{') => deep += 1,
                        Some('}') => deep -= 1,
                        Some('\\') => self.i += 1,
                        Some(_) => {}
                        None => {
                            self.odd = true;
                            break;
                        }
                    }
                    self.i += 1;
                }
                let text: String = self.chars[from.min(self.chars.len())..self.i.saturating_sub(1).max(from).min(self.chars.len())].iter().collect();
                // `${(e)x}` runs what is in x.
                self.odd |= text.starts_with('(');
                self.fills(&text);
                word.filled = true;
                word.text.push('$');
                word.text.push_str(&text);
            }
            Some('\'') => {
                self.i += 2;
                self.escapes(word);
            }
            Some('"') => {
                self.i += 2;
                self.double(word, true);
            }
            Some(c) if c.is_alphanumeric() || matches!(c, '_' | '@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                word.filled = true;
                word.text.push('$');
                self.i += 1;
                if c.is_alphabetic() || c == '_' {
                    while let Some(c) = self.at(0).filter(|c| c.is_alphanumeric() || *c == '_') {
                        word.text.push(c);
                        self.i += 1;
                    }
                } else {
                    word.text.push(c);
                    self.i += 1;
                }
            }
            _ => {
                word.text.push('$');
                self.i += 1;
            }
        }
    }

    /// `$'…'`, where `\x41` is a character.
    fn escapes(&mut self, word: &mut Word) {
        loop {
            let Some(c) = self.at(0) else {
                self.odd = true;
                return;
            };
            self.i += 1;
            match c {
                '\'' => return,
                '\\' => {
                    let Some(e) = self.at(0) else { continue };
                    self.i += 1;
                    let (radix, most) = match e {
                        'x' => (16, 2),
                        'u' => (16, 4),
                        'U' => (16, 8),
                        '0'..='7' => (8, 3),
                        _ => (0, 0),
                    };
                    if radix == 0 {
                        word.text.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            e => e,
                        });
                        continue;
                    }
                    if radix == 8 {
                        self.i -= 1;
                    }
                    let mut code = 0;
                    for _ in 0..most {
                        let Some(d) = self.at(0).and_then(|c| c.to_digit(radix)) else { break };
                        code = code * radix + d;
                        self.i += 1;
                    }
                    word.text.extend(char::from_u32(code));
                }
                c => word.text.push(c),
            }
        }
    }

    fn backticks(&mut self, word: &mut Word) {
        self.i += 1;
        let mut text = String::new();
        loop {
            match self.at(0) {
                None => {
                    self.odd = true;
                    break;
                }
                Some('`') => {
                    self.i += 1;
                    break;
                }
                Some('\\') if matches!(self.at(1), Some('`' | '\\' | '$')) => {
                    text.extend(self.at(1));
                    self.i += 2;
                }
                Some(c) => {
                    text.push(c);
                    self.i += 1;
                }
            }
        }
        self.inside(&text, |r| r.commands(None));
        word.filled = true;
        word.text.push('$');
    }

    /// The commands that `$( )` and backticks inside `text` would run.
    fn fills(&mut self, text: &str) {
        if text.contains("$(") || text.contains('`') {
            self.inside(text, |r| r.double(&mut Word::default(), false));
        }
    }

    /// Reads another piece of text as part of this line.
    fn inside(&mut self, text: &str, how: impl FnOnce(&mut Self)) {
        if self.depth > DEEPEST {
            self.odd = true;
            return;
        }
        let chars = std::mem::replace(&mut self.chars, text.chars().collect());
        let i = std::mem::take(&mut self.i);
        let waiting = std::mem::take(&mut self.waiting);
        self.depth += 1;
        how(self);
        self.depth -= 1;
        self.odd |= !self.waiting.is_empty();
        (self.chars, self.i, self.waiting) = (chars, i, waiting);
    }

    /// After the end of a line: the text of the here-documents it began.
    fn here_documents(&mut self) {
        for w in std::mem::take(&mut self.waiting) {
            let mut text = String::new();
            loop {
                if self.i >= self.chars.len() {
                    self.odd = true;
                    break;
                }
                let line: String = self.chars[self.i..].iter().take_while(|c| **c != '\n').collect();
                self.i = (self.i + line.chars().count() + 1).min(self.chars.len());
                if (if w.tabs { line.trim_start_matches('\t') } else { &line }) == w.end {
                    break;
                }
                text.push_str(&line);
                text.push('\n');
            }
            if w.fills {
                self.fills(&text);
            }
            self.docs[w.doc] = text;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commands of a line, words joined by `·`.
    fn split(line: &str) -> Vec<String> {
        read(line).commands.iter().map(|c| c.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join("·")).collect()
    }

    #[test]
    fn a_line_comes_apart_where_a_shell_would_split_it() {
        assert_eq!(split("ls -la 'a b' | grep x && echo \"done; ok\" ; pwd"), ["ls·-la·a b", "grep·x", "echo·done; ok", "pwd"]);
        assert_eq!(split("cd x\nmake # not this; rm y\necho z"), ["cd·x", "make", "echo·z"]);
        assert_eq!(split("(cd x; ls) & { pwd; }"), ["cd·x", "ls", "{·pwd", "}"]);
        assert_eq!(split("find . -exec grep -l x {} +"), ["find·.·-exec·grep·-l·x·{}·+"]);
        assert_eq!(split("echo a\\ b\\;c"), ["echo·a b;c"]);
        assert_eq!(split("f() { ls; }; f"), ["{·ls", "}", "f"]);
        assert!(split("   # nothing").is_empty());
        let piped: Vec<bool> = read("a | b || c | (d; e)").commands.iter().map(|c| c.piped).collect();
        assert_eq!(piped, [false, true, false, true, false]);
    }

    #[test]
    fn commands_inside_other_words_are_found() {
        assert_eq!(split("echo \"$(date)\"; pwd"), ["date", "echo·$", "pwd"]);
        assert_eq!(split("echo \"now: `date +%H`\"; pwd"), ["date·+%H", "echo·now: $", "pwd"]);
        assert_eq!(split("a $(b $(c \"$(d)\"))"), ["d", "c·$", "b·$", "a·$"]);
        assert_eq!(split("diff <(sort a) <(sort b)"), ["sort·a", "sort·b", "diff·$·$"]);
        assert_eq!(split("echo ${x:-$(whoami)} $((1 + $(id -u)))"), ["whoami", "id·-u", "echo·$x:-$(whoami)·$"]);
        assert_eq!(split("echo '$(date)'"), ["echo·$(date)"]);
        assert!(read("echo \\$(date)").odd, "a backslash hides the dollar, not the brackets");
        assert_eq!(split("cat <<EOF\nhi $(whoami)\nEOF\npwd"), ["cat", "whoami", "pwd"]);
        assert_eq!(split("cat <<'EOF'\nhi $(whoami)\nEOF\npwd"), ["cat", "pwd"]);
    }

    #[test]
    fn quotes_and_escapes_are_undone() {
        assert_eq!(split("cat ~/.a''w\\s/x \"y\"'z'"), ["cat·~/.aws/x·yz"]);
        assert_eq!(split("cat $'\\x2e\\141ws' $'a\\'b'"), ["cat·.aws·a'b"]);
        assert_eq!(split("echo \"a\\\"b\\n\""), ["echo·a\"b\\n"]);
        let w = |line: &str| read(line).commands[0].words[1].clone();
        assert!(w("ls *.txt").pattern && !w("ls '*.txt'").pattern && !w("ls \\*").pattern);
        assert!(w("ls {a,b}").pattern && w("ls {1..3}").pattern && !w("xargs {}").pattern);
        assert!(w("ls $x").filled && w("ls \"${x}/y\"").filled && !w("ls '$x'").filled);
        assert_eq!(w("ls \"${HOME}/y\"").text, "$HOME/y");
    }

    #[test]
    fn it_says_where_a_command_writes_and_what_it_is_fed() {
        let writes = |line: &str| -> Vec<String> { read(line).commands.iter().flat_map(|c| c.writes.iter().map(|w| w.text.clone())).collect() };
        assert_eq!(writes("echo a > /tmp/x; echo b >> '~/y z' 2>&1"), ["/tmp/x", "~/y z"]);
        assert_eq!(writes("make &> log 2>err >|all"), ["log", "err", "all"]);
        assert_eq!(writes("echo x >! a >>! b &>>| c >&! d >& e"), ["a", "b", "c", "d", "e"]);
        assert_eq!(writes("ls 2>&1 >&2 | wc"), Vec::<String>::new());
        assert_eq!(writes("[ 3 -gt 2 ] && echo '>' x"), Vec::<String>::new());
        let c = &read("sort < in.txt > out.txt").commands[0];
        assert_eq!((c.reads[0].text.as_str(), c.words.len()), ("in.txt", 1));
        assert_eq!(read("bash <<'END'\nls\nEND").commands[0].input.as_deref(), Some("ls\n"));
        assert_eq!(read("bash <<-END\n\tls\n\tEND\n").commands[0].input.as_deref(), Some("\tls\n"));
        assert_eq!(read("bash <<< 'ls -la'").commands[0].input.as_deref(), Some("ls -la"));
        assert_eq!(read("echo hi && rm x > log").commands[1].raw, "rm x > log");
    }

    #[test]
    fn what_cannot_be_read_with_certainty_is_said_to_be_odd() {
        for odd in ["echo )", "echo 'a", "echo \"a", "echo $(date", "echo `date", "cat <<EOF\nx", "ls *(.)", "echo ${(e)x}", "echo >", "echo ${x"] {
            assert!(read(odd).odd, "{odd}");
        }
        for plain in ["ls -la", "for f in *.txt; do wc -l \"$f\"; done", "if [ -f x ]; then cat x; fi", "case $x in a) ls;; esac", "npm run dev 2>&1 | head", "cat <<EOF\nx\nEOF"] {
            assert!(!read(plain).odd, "{plain}");
        }
        // Whatever it is given, it ends.
        for wild in ["((((((((((((((((((((((((((((((((", "$($($($($($($($($($($($($($($($($($($($($($($($($(", "`\\`\\`\\``", "<<<<<", "&&&|||;;;", "\\", "$", "${", "$((", "$'\\x", "'"] {
            read(wild);
        }
    }
}
