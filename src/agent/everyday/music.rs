//! Playing music in the player this user has, and the sound itself.
//!
//! A song's name has to become something the player can start. YouTube Music and Apple Music have
//! a public search of their own, asked directly by whisp (only the words of the song go out, and
//! only to the company whose player is about to play it). Spotify has none without signing in, so
//! there the search is opened in the app and its Play button pressed.

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use super::super::shell;
use super::super::tools::Toolbox;
use super::super::uiplan::{Act, Node};
use super::{encode, words, LOOKS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Spotify,
    YouTubeMusic,
    AppleMusic,
}

impl Service {
    const ALL: [Self; 3] = [Self::Spotify, Self::YouTubeMusic, Self::AppleMusic];

    /// The app's name as installed.
    pub fn app(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify",
            Self::YouTubeMusic => "YouTube Music",
            Self::AppleMusic => "Music",
        }
    }

    /// The player these words name, also inside a remembered preference ("YouTube Music
    /// (installed web app)").
    pub fn named(text: &str) -> Option<Self> {
        let text = format!(" {} ", words(text).join(" "));
        let has = |w: &str| text.contains(&format!(" {w} "));
        if has("spotify") {
            Some(Self::Spotify)
        } else if has("youtube music") || has("yt music") || has("you tube music") {
            Some(Self::YouTubeMusic)
        } else if has("apple music") || has("itunes") || text == " music " || text == " music app " {
            Some(Self::AppleMusic)
        } else {
            None
        }
    }
}

/// A song as a search found it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Song {
    title: String,
    artist: String,
    /// Where it plays: a video id, or an address.
    at: String,
}

impl Song {
    fn said(&self) -> String {
        if self.artist.is_empty() { format!("\"{}\"", self.title) } else { format!("\"{}\" by {}", self.title, self.artist) }
    }
}

/// The song that has most of the words asked for; the first of those, since a search puts the
/// best known one on top.
fn best(songs: Vec<Song>, what: &str) -> Option<Song> {
    let asked: Vec<String> = words(what).into_iter().filter(|w| !["by", "the", "a", "song", "from"].contains(&w.as_str())).collect();
    let fit = |s: &Song| {
        let has = words(&format!("{} {}", s.title, s.artist));
        asked.iter().filter(|w| has.contains(w)).count()
    };
    let top = songs.iter().map(fit).max()?;
    songs.into_iter().find(|s| fit(s) == top)
}

/// The songs in YouTube Music's own search answer, in its order.
fn youtube_songs(answer: &Value) -> Vec<Song> {
    fn walk(v: &Value, out: &mut Vec<Song>) {
        match v {
            Value::Object(o) => {
                if let Some(item) = o.get("musicResponsiveListItemRenderer") {
                    let column = |i: usize| -> Vec<&str> {
                        let runs = &item["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"];
                        runs.as_array().map(|r| r.iter().filter_map(|x| x["text"].as_str()).collect()).unwrap_or_default()
                    };
                    if let (Some(id), Some(title)) = (item["playlistItemData"]["videoId"].as_str(), column(0).first()) {
                        // An id goes into an address: only what an id is made of.
                        if id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                            let artist = column(1).into_iter().take_while(|t| t.trim() != "•").collect::<String>();
                            out.push(Song { title: (*title).to_owned(), artist, at: id.to_owned() });
                        }
                    }
                    return;
                }
                o.values().for_each(|v| walk(v, out));
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(answer, &mut out);
    out
}

fn apple_songs(answer: &Value) -> Vec<Song> {
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
    answer["results"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|r| Song { title: text(r, "trackName"), artist: text(r, "artistName"), at: text(r, "trackViewUrl") })
                .filter(|s| !s.title.is_empty() && s.at.starts_with("https://music.apple.com/"))
                .collect()
        })
        .unwrap_or_default()
}

/// One request to a search, with the Mac's own `curl`: it knows the company's proxy and
/// certificates, follows nothing to another address, and gives up after a few seconds.
fn ask(url: &str, body: Option<&Value>) -> Result<Value> {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-sS", "--fail", "--proto", "=https", "-m", "6", "--max-filesize", "4000000", "-A", "Mozilla/5.0", "-H", "Accept: application/json"]);
    if let Some(body) = body {
        cmd.args(["-H", "Content-Type: application/json", "--data-raw", &body.to_string()]);
    }
    if let Some(env) = shell::login_env() {
        cmd.envs(env.iter().filter(|(k, _)| k.to_lowercase().ends_with("_proxy")));
    }
    let out = cmd.arg(url).stdin(Stdio::null()).output().context("running curl")?;
    if !out.status.success() {
        bail!("the search did not answer ({})", String::from_utf8_lossy(&out.stderr).trim());
    }
    serde_json::from_slice(&out.stdout).context("the search answered something else than expected")
}

/// YouTube Music's search for songs. `params` is its own "Songs" filter.
fn youtube_search(what: &str) -> Result<Vec<Song>> {
    let body = json!({
        "context": {"client": {"clientName": "WEB_REMIX", "clientVersion": "1.20261201.01.00", "hl": "en"}},
        "query": what,
        "params": "EgWKAQIIAWoKEAkQBRAKEAMQBA==",
    });
    Ok(youtube_songs(&ask("https://music.youtube.com/youtubei/v1/search?prettyPrint=false", Some(&body))?))
}

fn apple_search(what: &str) -> Result<Vec<Song>> {
    let country = std::env::var("LANG").ok().and_then(|l| l.split(['_', '.']).nth(1).map(str::to_owned)).filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()));
    let url = format!("https://itunes.apple.com/search?entity=song&limit=5&country={}&term={}", country.as_deref().unwrap_or("US"), encode(what));
    Ok(apple_songs(&ask(&url, None)?))
}

/// The Play button for what was asked: Spotify names it "Play Tum Hi Ho by Arijit Singh".
fn play_button<'a>(nodes: &'a [Node], what: &str) -> Option<&'a Node> {
    let asked: Vec<String> = words(what).into_iter().filter(|w| w != "by").collect();
    nodes.iter().find(|n| {
        let title = words(&n.title);
        n.role.contains("Button") && title.first().is_some_and(|w| w == "play") && !asked.is_empty() && asked.iter().all(|w| title[1..].contains(w))
    })
}

/// Plays the first song of the user's own library that fits, and says which.
const FROM_LIBRARY: &str = r#"on run argv
tell application "Music"
set hits to (search library playlist 1 for (item 1 of argv))
if hits is {} then return ""
play item 1 of hits
return (name of current track) & linefeed & (artist of current track)
end tell
end run"#;

/// One of the keyboard's own keys (play, brighter, darker): its number, then modifier flags. The
/// play key reaches whichever app is playing, a web player too.
const SPECIAL_KEY: &str = r#"function run(argv) {
ObjC.import('AppKit'); ObjC.import('CoreGraphics');
[10, 11].forEach(function (state) {
var e = $.NSEvent.otherEventWithTypeLocationModifierFlagsTimestampWindowNumberContextSubtypeData1Data2(14, {x: 0, y: 0}, (state << 8) | Number(argv[1]), 0, 0, $(), 8, (Number(argv[0]) << 16) | (state << 8), -1);
$.CGEventPost(0, e.CGEvent);
});
}"#;

impl Toolbox {
    /// The player to use: the one named, the one remembered, one that is open, one that was
    /// installed on purpose, and only then the one that came with the Mac.
    fn music_app(&self, named: &str) -> Result<Service> {
        if !named.trim().is_empty() {
            return Service::named(named).ok_or_else(|| anyhow!("whisp has no ready-made way to play in {named}: use `open` and `ui`"));
        }
        if let Some(kept) = self.memory.value("music app").and_then(|v| Service::named(&v)) {
            return Ok(kept);
        }
        let open = super::super::open_apps();
        let is_open = |s: &Service| open.iter().any(|o| o.eq_ignore_ascii_case(s.app()));
        let installed = |s: &Service| self.apps.read().is_ok_and(|a| a.apps.iter().any(|x| x.name.eq_ignore_ascii_case(s.app())));
        let all = Service::ALL.iter();
        Ok(*all.clone().find(|s| is_open(s)).or_else(|| all.clone().find(|s| installed(s))).unwrap_or(&Service::AppleMusic))
    }

    pub(super) fn play(&self, what: &str, app: &str) -> Result<String> {
        let service = self.music_app(app)?;
        if what.is_empty() {
            return self.go_on_playing(service);
        }
        self.may(&format!("play {what} in {}", service.app()))?;
        self.front.acting(&format!("Finding {what}"));
        match service {
            Service::YouTubeMusic => {
                let song = best(youtube_search(what)?, what).ok_or_else(|| anyhow!("YouTube Music has no song like \"{what}\""))?;
                let link = format!("https://music.youtube.com/watch?v={}", song.at);
                let own_app = self.apps.read().is_ok_and(|a| a.apps.iter().any(|x| x.name == service.app()));
                self.open_with(&link, own_app.then_some(service.app()))?;
                Ok(format!("opened {} in YouTube Music, which starts it", song.said()))
            }
            Service::AppleMusic => {
                if let Some(song) = self.script(FROM_LIBRARY, &[what]).ok().filter(|s| !s.trim().is_empty()) {
                    return Ok(format!("playing {} from the library in Apple Music", song.trim().replace('\n', " by ")));
                }
                let song = best(apple_search(what)?, what).ok_or_else(|| anyhow!("Apple Music has no song like \"{what}\""))?;
                self.open_with(&song.at.replacen("https://", "music://", 1), None)?;
                self.press_play("Music", &song.title)?;
                Ok(format!("playing {} in Apple Music", song.said()))
            }
            Service::Spotify => {
                self.open_with(&format!("spotify:search:{}", encode(what)), None)?;
                self.press_play("Spotify", what)?;
                Ok(format!("playing {what} in Spotify"))
            }
        }
    }

    /// Presses the Play button for this in the player's window, and makes sure it plays.
    fn press_play(&self, app: &str, what: &str) -> Result<()> {
        let button = self.look_for(app, LOOKS, |nodes| {
            let named = play_button(nodes, what);
            // An album's page in Music has one plain Play button at the top.
            named.or_else(|| nodes.iter().find(|n| app == "Music" && n.role.contains("Button") && n.title == "Play")).cloned()
        })?;
        let Some(button) = button else {
            bail!(
                "{app} shows the search for {what}, but no Play button for it was found. Press the right result with `ui`. What is there:\n{}",
                self.window_text(app, 3_000)
            );
        };
        self.screen.perform(app, button.id, &Act::Press)?;
        let state = format!("tell application \"{app}\" to return player state as string");
        for _ in 0..8 {
            if !cfg!(target_os = "macos") || self.script(&state, &[]).is_ok_and(|s| s.trim() == "playing") {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        bail!("Play was pressed in {app} but nothing plays. Look at the window: it may need the user to sign in or subscribe.")
    }

    /// "Play some music": the player goes on with what it has.
    fn go_on_playing(&self, service: Service) -> Result<String> {
        if service == Service::YouTubeMusic {
            bail!("YouTube Music can't be told to just go on: play what the user likes (see what you know about them), or open it and press Play on their first mix with `ui`");
        }
        self.may(&format!("play music in {}", service.app()))?;
        self.script(&format!("tell application \"{}\" to play", service.app()), &[])?;
        Ok(format!("playing in {}", service.app()))
    }

    pub(super) fn player(&self, command: &str) -> Result<String> {
        let (verb, key) = match command.trim().to_lowercase().as_str() {
            "pause" | "stop" => ("pause", 16),
            "resume" | "play" => ("play", 16),
            "next" | "skip" => ("next track", 17),
            "previous" | "back" => ("previous track", 18),
            other => bail!("\"{other}\" is not pause, resume, next or previous"),
        };
        self.may(&format!("{verb} the music"))?;
        let open = super::super::open_apps();
        for app in ["Spotify", "Music"] {
            if !open.iter().any(|o| o == app) {
                continue;
            }
            let state = self.script(&format!("tell application \"{app}\" to return player state as string"), &[]).unwrap_or_default();
            // Of two open players, the one that is playing; for "resume", the one that was.
            if state.trim() == if verb == "play" { "paused" } else { "playing" } {
                self.script(&format!("tell application \"{app}\" to {verb}"), &[])?;
                return Ok(format!("{verb} in {app}"));
            }
        }
        // The key plays when nothing does: "pause" must never start the music.
        if verb == "pause" && !self.sound_plays() {
            return Ok("nothing was playing".into());
        }
        self.special_key(key, 0)?;
        Ok(format!("{verb}, with the media key"))
    }

    /// Presses one of the keyboard's own keys. Never in tests: on a Mac it is real.
    pub(super) fn special_key(&self, key: u8, flags: u64) -> Result<()> {
        if cfg!(target_os = "macos") && !cfg!(test) {
            self.program("/usr/bin/osascript", &["-l", "JavaScript", "-e", SPECIAL_KEY, &key.to_string(), &flags.to_string()])?;
        }
        Ok(())
    }

    /// Whether any app has said it is playing sound.
    fn sound_plays(&self) -> bool {
        cfg!(target_os = "macos") && self.program("/usr/bin/pmset", &["-g", "assertions"]).is_ok_and(|s| s.contains("Resources: audio-out"))
    }

    pub(super) fn volume(&self, to: &str) -> Result<String> {
        let script = match to.trim().trim_end_matches('%').to_lowercase().as_str() {
            "up" => "set volume output volume ((output volume of (get volume settings)) + 12) without output muted".to_owned(),
            "down" => "set volume output volume ((output volume of (get volume settings)) - 12)".to_owned(),
            "mute" => "set volume with output muted".to_owned(),
            "unmute" => "set volume without output muted".to_owned(),
            n => match n.parse::<u8>() {
                Ok(n) if n <= 100 => format!("set volume output volume {n}{}", if n > 0 { " without output muted" } else { "" }),
                _ => bail!("the volume goes to up, down, mute, unmute or a number from 0 to 100, not \"{n}\""),
            },
        };
        self.may("change the volume")?;
        self.script(&script, &[])?;
        Ok(format!("volume: {to}"))
    }

    /// One of whisp's own scripts. What the user said goes in as an argument, never as script.
    fn script(&self, script: &str, args: &[&str]) -> Result<String> {
        if !cfg!(target_os = "macos") {
            return Ok(String::new());
        }
        let all: Vec<&str> = ["-e", script].into_iter().chain(args.iter().copied()).collect();
        self.program("/usr/bin/osascript", &all)
    }

    pub(super) fn program(&self, program: &str, args: &[&str]) -> Result<String> {
        let out = shell::run_program(program, args, Duration::from_secs(12), &self.cancel)?;
        if out.code != Some(0) {
            bail!("{}{}", out.text.trim(), super::super::tools::automation_hint(&out.text));
        }
        Ok(out.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::appmap::App;
    use crate::agent::tools::testing::bench;
    use crate::agent::uiplan::fake::{node, FakeScreen};
    use std::sync::Arc;

    fn song(title: &str, artist: &str) -> Song {
        Song { title: title.into(), artist: artist.into(), at: "x".into() }
    }

    #[test]
    fn a_player_is_known_by_any_of_its_names() {
        assert_eq!(Service::named("YouTube Music (installed web app)"), Some(Service::YouTubeMusic));
        assert_eq!(Service::named("yt music"), Some(Service::YouTubeMusic));
        assert_eq!(Service::named("on Spotify, liked songs"), Some(Service::Spotify));
        assert_eq!(Service::named("Apple Music"), Some(Service::AppleMusic));
        assert_eq!(Service::named("Music"), Some(Service::AppleMusic));
        assert_eq!(Service::named("the living room speaker"), None);
    }

    #[test]
    fn the_song_with_the_words_asked_for_is_played() {
        let all = vec![song("Tum Hi Ho (Lofi)", "Someone"), song("Tum Hi Ho", "Arijit Singh"), song("Tum Hi Ho", "Arijit Singh, Live")];
        assert_eq!(best(all.clone(), "tum hi ho by arijit singh"), Some(all[1].clone()));
        // Nothing sets them apart: the search's own first.
        assert_eq!(best(all.clone(), "tum hi ho"), Some(all[0].clone()));
        assert_eq!(best(vec![], "x"), None);
    }

    #[test]
    fn youtube_musics_answer_is_read() {
        let item = |id: &str, title: &str| {
            json!({"musicResponsiveListItemRenderer": {
                "playlistItemData": {"videoId": id},
                "flexColumns": [
                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": title}]}}},
                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Arijit Singh"}, {"text": " & "}, {"text": "Mithoon"}, {"text": " • "}, {"text": "Aashiqui 2"}]}}}]}})
        };
        let answer = json!({"contents": {"tabs": [{"shelf": {"contents": [item("fsiPzT50ZiM", "Tum Hi Ho"), item("bad&id=evil", "Nope")]}}]}});
        let songs = youtube_songs(&answer);
        assert_eq!(songs, [Song { title: "Tum Hi Ho".into(), artist: "Arijit Singh & Mithoon".into(), at: "fsiPzT50ZiM".into() }]);
        assert_eq!(songs[0].said(), "\"Tum Hi Ho\" by Arijit Singh & Mithoon");
        let apple = json!({"results": [
            {"trackName": "Tum Hi Ho", "artistName": "Mithoon", "trackViewUrl": "https://music.apple.com/in/album/x/1?i=2"},
            {"trackName": "Elsewhere", "artistName": "Y", "trackViewUrl": "https://example.com/"}]});
        assert_eq!(apple_songs(&apple).len(), 1);
    }

    #[test]
    fn the_users_own_player_is_used_without_being_named() {
        let b = bench("music-app", true, Arc::new(FakeScreen::new(vec![vec![]], 1)));
        let have = |names: &[&str]| {
            b.tools.apps.write().unwrap().apps = names.iter().map(|n| App { name: n.to_string(), path: format!("/Applications/{n}.app").into(), chrome_app: false, scriptable: false }).collect();
        };
        have(&["Music", "YouTube Music", "Notes"]);
        // (On a Mac, a player that happens to be open comes first.)
        if !cfg!(target_os = "macos") {
            assert_eq!(b.tools.music_app("").unwrap(), Service::YouTubeMusic);
            have(&["Notes"]);
            assert_eq!(b.tools.music_app("").unwrap(), Service::AppleMusic);
        }
        b.tools.memory.save("preference", "music app", "Spotify, he likes liked songs").unwrap();
        assert_eq!(b.tools.music_app("").unwrap(), Service::Spotify);
        assert_eq!(b.tools.music_app("Apple Music").unwrap(), Service::AppleMusic);
        assert!(b.tools.music_app("Winamp").is_err());
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn spotifys_play_button_is_pressed_for_the_song_asked_for() {
        // On a Mac this would really play.
        if cfg!(target_os = "macos") {
            return;
        }
        let loading = vec![node(0, "Window", "Spotify"), node(1, "Button", "Play")];
        let results = vec![
            node(0, "Window", "Spotify"),
            node(1, "Button", "Play"),
            node(1, "Button", "Play Blinding Lights by The Weeknd"),
            node(1, "Button", "Play Tum Hi Ho by Mithoon, Arijit Singh"),
        ];
        let screen = Arc::new(FakeScreen::new(vec![loading, results], 2));
        let b = bench("spotify", true, screen.clone());
        let out = b.tools.call("everyday", &json!({"action":"play","what":"Tum Hi Ho by Arijit Singh","app":"spotify"}));
        assert!(!out.error, "{out:?}");
        assert_eq!(screen.log(), ["Press Spotify/Button \"Play Tum Hi Ho by Mithoon, Arijit Singh\""]);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }
}
