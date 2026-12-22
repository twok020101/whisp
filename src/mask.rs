//! Hides what people wrote and who they are in a window dump, and keeps its shape, so that
//! `whisp probe-app` output can go into a public issue: `Priya Nair, muted` becomes
//! `Xxxxx Xxxx, muted`.

/// Words a call window's own controls use. Everything else is masked.
const KEEP: &[&str] = &[
    "active", "audio", "available", "button", "call", "camera", "caption", "captions", "chat", "closed", "computer",
    "connected", "context", "end", "guest", "hand", "has", "host", "huddle", "in", "is", "join", "leave", "live",
    "meeting", "menu", "mic", "microphone", "more", "mute", "muted", "myself", "of", "off", "on", "options",
    "panel", "participant", "participants", "people", "pinned", "presenting", "raised", "recording", "screen", "share",
    "sharing", "show", "speaker", "speaking", "start", "stop", "talking", "transcript", "turn", "unmute", "unmuted",
    "video", "view", "window", "you", "your",
];

/// `text` with every letter outside [`KEEP`] as `x` (or `X`) and every digit as `9`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars().chain(['\0']) {
        if c.is_alphanumeric() {
            word.push(c);
            continue;
        }
        if KEEP.contains(&word.to_lowercase().as_str()) {
            out.push_str(&word);
        } else {
            out.extend(word.chars().map(shape));
        }
        word.clear();
        if c != '\0' {
            // Emoji and marks (Devanagari vowel signs, accents) say something too.
            out.push(if c.is_ascii() || c.is_whitespace() { c } else { '·' });
        }
    }
    out
}

/// An element's id. Developers write these, so the words stay; an id that carries a number, an
/// address or anything long may name a person or a call, so that part is masked.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn id(id: &str) -> String {
    if id.contains('@') {
        return text(id);
    }
    id.split_inclusive(|c: char| !c.is_ascii_alphanumeric())
        .map(|part| {
            let plain = part.chars().filter(|c| c.is_alphanumeric()).count() <= 24;
            let digits = part.chars().any(|c| c.is_ascii_digit());
            if plain && !digits && part.is_ascii() { part.to_owned() } else { part.chars().map(shape).collect() }
        })
        .collect()
}

/// The processes of the app bundle `name` in `ps -axo pid=,comm=` output. Helpers live in a
/// bundle inside the app's and have no windows, so they are left out.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn app_pids(ps: &str, name: &str) -> Vec<i32> {
    let name = name.trim_end_matches(".app").to_lowercase();
    ps.lines()
        .filter_map(|l| {
            let (pid, path) = l.trim().split_once(' ')?;
            let path = path.trim().to_lowercase();
            let (before, _) = path.split_once(".app/contents/macos/")?;
            let bundle = before.rsplit('/').next()?;
            (bundle == name && !before.contains(".app/")).then(|| pid.parse().ok())?
        })
        .collect()
}

fn shape(c: char) -> char {
    match c {
        c if c.is_numeric() => '9',
        c if c.is_uppercase() => 'X',
        c if c.is_alphabetic() => 'x',
        c if c.is_ascii() => c,
        _ => '·',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_words_go_and_the_controls_stay() {
        assert_eq!(text("Priya Nair (Product, Acme), muted, Context menu is available"), "Xxxxx Xxxx (Xxxxxxx, Xxxx), muted, Context menu is available");
        assert_eq!(text("Turn on captions"), "Turn on captions");
        assert_eq!(text("call me on 98765"), "call xx on 99999");
        assert_eq!(text(""), "");
    }

    #[test]
    fn an_app_is_found_by_its_bundle_name_without_its_helpers() {
        let ps = "  501 /Applications/zoom.us.app/Contents/MacOS/zoom.us\n\
                  502 /Applications/Slack.app/Contents/MacOS/Slack\n\
                  503 /Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper\n\
                  504 /usr/bin/zoom.us\n";
        assert_eq!(app_pids(ps, "zoom.us"), [501]);
        assert_eq!(app_pids(ps, "slack.app"), [502]);
        assert!(app_pids(ps, "Webex").is_empty());
    }

    #[test]
    fn other_scripts_and_emoji_do_not_leak() {
        for secret in ["प्रिया नायर", "José Ñuñez", "李小龙", "🎉 done"] {
            let masked = text(secret);
            assert!(masked.chars().all(|c| "Xx9· ".contains(c)), "{masked}");
        }
    }

    #[test]
    fn ids_keep_their_words_and_lose_numbers_and_addresses() {
        assert_eq!(id("microphone-button"), "microphone-button");
        assert_eq!(id("participant-8f3a21-tile"), "participant-9x9x99-tile");
        assert_eq!(id("tile-priya@acme.com"), "xxxx-xxxxx@xxxx.xxx");
    }
}
