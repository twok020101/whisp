use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::widgets::ListState;
use ratatui::Terminal;

use super::draw::transcript_line;
use super::palette::Cmd;
use super::widgets::compact;
use super::*;
use crate::config::Config;
use crate::llm::{ModelInfo, Provider};
use crate::meeting::Manual;
use crate::shortcut::{Action, Shortcut, Shortcuts};
use crate::stt::Transcriber;
use crate::{status, theme, transcript};

/// The settings in use are one copy for the whole program, so tests that change them take turns,
/// each starting from its own.
fn live_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn app_with(cfg: Config, cfg_path: Option<PathBuf>) -> (App, Arc<Shortcuts>, Receiver<Msg>) {
    let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap()));
    let llm: Arc<dyn Provider> = Arc::from(crate::llm::from_config(&cfg.llm, rt).unwrap());
    let stt = Arc::new(Transcriber::new("x".into(), "y".into(), 0));
    let cfg = Arc::new(cfg);
    crate::config::set_live(cfg.clone());
    let (shortcuts, _) = Shortcuts::from_config(&cfg.dictation.hotkey, &cfg.meeting.hotkey);
    let shortcuts = Arc::new(shortcuts);
    let manual = Arc::new(Manual::new(cfg.clone(), stt.clone(), llm.clone()));
    let (tx, rx) = channel();
    let app = App::new(cfg, cfg_path, Parts { stt, llm, shortcuts: shortcuts.clone(), manual, agent: None, remote: None }, tx);
    (app, shortcuts, rx)
}

fn screen(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
        .collect()
}

fn press(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn type_in(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_input_key(press(KeyCode::Char(c)));
    }
    app.on_input_key(press(KeyCode::Enter));
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("whisp-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Draws and, with WHISP_DUMP_UI set, writes the screen as text and HTML for screenshots.
fn draw(app: &mut App, term: &mut Terminal<TestBackend>, name: &str) -> String {
    term.draw(|f| app.draw(f)).unwrap();
    let text = screen(term);
    if let Ok(dir) = std::env::var("WHISP_DUMP_UI") {
        std::fs::write(format!("{dir}/{name}.txt"), &text).unwrap();
        std::fs::write(format!("{dir}/{name}.html"), crate::snapshot::html(term.backend().buffer(), "#15141b")).unwrap();
    }
    text
}

#[test]
fn selection_stays_in_range() {
    let mut s = ListState::default();
    move_sel(&mut s, 3, 1);
    assert_eq!(s.selected(), Some(1));
    move_sel(&mut s, 3, 10);
    assert_eq!(s.selected(), Some(2));
    move_sel(&mut s, 3, -10);
    assert_eq!(s.selected(), Some(0));
    move_sel(&mut s, 0, 1);
    assert_eq!(s.selected(), None);
}

/// A big call: 18 people, counted as 32 voices.
#[test]
fn a_call_with_32_speakers_can_be_read_and_named() {
    let dir = temp_dir("many");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    cfg.meeting.my_name = "Me".into();
    cfg.meeting.notes_dir = dir.clone();
    let mut said = "[00:00] Me (en): hello everyone\n".to_owned();
    for i in 1..=32 {
        said.push_str(&format!("[00:{i:02}] Speaker {i} (en): this is voice {i}\n"));
    }
    std::fs::write(dir.join("2026-12-15 1000 Town hall.md"), transcript::note_markdown("Town hall", "2026-12-15 10:00", 60, Some("## Summary\n- Plans"), &said)).unwrap();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, None);
    app.reload_notes();
    app.go(Screen::Notes);
    for (w, h) in [(130, 40), (96, 30), (80, 24), (60, 20), (30, 5)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        app.load_preview();
        let notes = draw(&mut app, &mut term, &format!("many-{w}-notes"));
        if h >= 24 {
            assert!(notes.contains("32 voices without a name"), "{w}x{h}: the note asks for names\n{notes}");
            assert!(notes.contains("SUMMARY"), "{w}x{h}: the speakers leave room for the notes\n{notes}");
        }
        app.start_naming();
        for i in 0..32 {
            app.naming.as_mut().unwrap().sel = i;
            app.input = Input::None;
            let list = draw(&mut app, &mut term, &format!("many-{w}-naming-{i}"));
            app.input = Input::SpeakerName;
            app.buffer = "Asha".into();
            let typing = draw(&mut app, &mut term, &format!("many-{w}-typing-{i}"));
            if h >= 20 {
                assert!(list.contains(&format!("▌ ● Speaker {}", i + 1)), "{w}x{h}: the chosen speaker is on screen\n{list}");
                assert!(typing.contains(&format!("▌ ● Speaker {}", i + 1)), "{w}x{h}: and stays there while typing\n{typing}");
                assert!(typing.contains(&format!("Speaker {} is Asha", i + 1)), "{w}x{h}: the name being typed shows\n{typing}");
                assert!(typing.contains("save"), "{w}x{h}: the keys show\n{typing}");
            }
        }
        app.input = Input::None;
        app.buffer.clear();
        app.naming = None;
    }
}

#[test]
fn every_screen_draws() {
    theme::set_true_color(true);
    let dir = temp_dir("draw");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    cfg.meeting.my_name = "Kshitij".into();
    cfg.meeting.name_heard_as = vec!["Shitij".into()];
    cfg.dictation.words = vec!["Kubernetes".into(), "Bedrock".into()];
    cfg.dictation.replacements.insert("cube control".into(), "kubectl".into());
    cfg.meeting.notes_dir = dir.clone();
    let note = transcript::note_markdown(
        "Standup",
        "2026-12-15 10:00",
        5,
        Some("## Summary\n- Launch moves to Thursday\n- Pricing goes to the team before the call\n## Action items\n- [ ] ship it — Speaker 1\n- [x] send the deck — Kshitij"),
        "[00:00] Kshitij (en): hi everyone, quick one today\n[00:04] Speaker 1 (hi): namaste, I have two updates\n[00:09] Asha (en): pricing is ready\n",
    );
    std::fs::write(dir.join("2026-12-15 1000 Standup.md"), note).unwrap();
    std::fs::write(dir.join("2026-12-14 1600 Pricing review.md"), transcript::note_markdown("Pricing review", "2026-12-14 16:00", 30, None, "[00:00] Kshitij (en): ok\n")).unwrap();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, None);
    app.models = vec![
        ModelInfo { id: "global.anthropic.claude-haiku-5-5".into(), name: "Claude Haiku 5.5".into(), provider: "Anthropic".into(), kind: "profile" },
        ModelInfo { id: "global.anthropic.claude-sonnet-5-5".into(), name: "Claude Sonnet 5.5".into(), provider: "Anthropic".into(), kind: "profile" },
        ModelInfo { id: "amazon.nova-lite-v1:0".into(), name: "Nova Lite".into(), provider: "Amazon".into(), kind: "on demand" },
    ];
    app.models_state.select(Some(0));
    app.tests.insert(app.models[0].id.clone(), Ok(("Cleaned.".into(), 420)));
    app.reload_notes();
    app.refresh_summary();
    status::set_last_dictation("um so the launch moves to thursday", "So the launch moves to Thursday.", 300, 700);
    status::set_last_dictation("tell the team about the new pricing", "Tell the team about the new pricing.", 280, 650);

    let mut all = String::new();
    for (w, h) in [(130, 40), (96, 30)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        for s in Screen::ALL {
            app.go(s);
            app.load_preview();
            if s == Screen::Settings {
                for sec in Section::ALL {
                    app.section = sec;
                    all.push_str(&draw(&mut app, &mut term, &format!("{w}-settings-{}", sec.name().to_lowercase())));
                }
                // The Live captions row with its help.
                app.section = Section::Meetings;
                app.rows_sel[Section::Meetings.index()] = 1;
                let captions = draw(&mut app, &mut term, &format!("{w}-settings-captions"));
                assert!(captions.contains("Live captions"));
                all.push_str(&captions);
                app.rows_sel[Section::Meetings.index()] = 0;
            } else {
                all.push_str(&draw(&mut app, &mut term, &format!("{w}-{}", s.name().to_lowercase())));
            }
        }
        // Dialogs.
        app.go(Screen::Now);
        app.overlay = Some(Overlay::Palette { query: String::new(), sel: 0 });
        all.push_str(&draw(&mut app, &mut term, &format!("{w}-palette")));
        app.overlay = Some(Overlay::Palette { query: "dict".into(), sel: 0 });
        all.push_str(&draw(&mut app, &mut term, &format!("{w}-palette-query")));
        app.overlay = Some(Overlay::Help);
        all.push_str(&draw(&mut app, &mut term, &format!("{w}-help")));
        app.overlay = None;
        app.go(Screen::Notes);
        let standup = app.visible_notes().iter().position(|p| p.to_string_lossy().contains("Standup")).unwrap();
        app.notes_state.select(Some(standup));
        app.load_preview();
        app.start_naming();
        assert!(app.naming.is_some(), "the note has speakers to name");
        all.push_str(&draw(&mut app, &mut term, &format!("{w}-naming")));
        app.naming = None;
    }
    assert!(all.contains(if cfg!(target_os = "macos") { "⌃⌥M" } else { "Ctrl+Alt+M" }), "shortcuts read the way the system writes them");
    assert!(all.contains("Standup"));
    assert!(all.contains("Kshitij"));
    assert!(all.contains("1 voice without a name"), "the note says a voice needs a name");
    assert!(all.contains("Bedrock") && all.contains("kubectl"));

    // Live phases on Now.
    let mut term = Terminal::new(TestBackend::new(130, 40)).unwrap();
    app.go(Screen::Now);
    status::set_phase(status::Phase::Listening);
    for i in 0..60 {
        status::set_level(((i as f32) * 0.3).sin().abs() * 0.6);
    }
    status::set_partial("so the launch moves to");
    status::set_auto_stop_in(Some(1.2));
    let text = draw(&mut app, &mut term, "130-now-listening");
    assert!(text.contains("so the launch moves to"), "the live words show");
    status::set_phase(status::Phase::Cleaning);
    draw(&mut app, &mut term, "130-now-cleaning");
    status::set_auto_stop_in(None);
    status::set_partial("");
    status::set_phase(status::Phase::Idle);

    // A call being recorded: its lines, then the words being said now.
    status::set_meeting(Some("Teams call 14:30".into()));
    status::push_log("14:31:05 [00:12] Others (en): can we move the launch to Thursday?".into());
    status::push_log("14:31:20 [00:27] Kshitij (en): yes, I'll update the plan today".into());
    status::set_meeting_partial(Some("Others: and the pricing deck goes out on".into()));
    let text = draw(&mut app, &mut term, "130-now-meeting");
    assert!(text.contains("can we move the launch"), "the call's lines show");
    assert!(text.contains("the pricing deck goes out"), "and what is being said now");
    // A long call: the newest lines stay in sight however long the lines are.
    for i in 0..40 {
        status::push_log(format!("14:40:{i:02} [10:{i:02}] Others (en): line {i} of a long call where people keep talking about the plan"));
    }
    let text = draw(&mut app, &mut term, "130-now-meeting-long");
    assert!(text.contains("line 39 of a long call"), "the newest line shows");
    assert!(text.contains("the pricing deck goes out"), "with what is being said now under it");
    status::set_meeting_partial(None);

    // The room taken into the call.
    assert!(text.contains("adds the people around"), "the key for it shows during a call");
    status::set_meeting(Some("Room meeting 14:30".into()));
    status::set_meeting_room();
    status::push_log("14:41:05 [00:05] Room (en): shall we start with the budget?".into());
    let text = draw(&mut app, &mut term, "130-now-room");
    assert!(text.contains("Everyone here is recorded, and any call."));
    assert!(text.contains("shall we start with"));
    status::set_meeting(None);
    assert!(!status::snapshot().meeting_room, "the next recording starts as an ordinary one");

    // Small and tiny terminals still draw.
    for (w, h) in [(80, 24), (60, 16), (30, 8)] {
        let mut small = Terminal::new(TestBackend::new(w, h)).unwrap();
        for s in Screen::ALL {
            app.go(s);
            small.draw(|f| app.draw(f)).unwrap();
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_sets_and_saves_a_shortcut() {
    let dir = temp_dir("keys");
    let cfg_path = dir.join("config.toml");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    let _live = live_lock();
    let (mut app, shortcuts, rx) = app_with(cfg, Some(cfg_path.clone()));
    app.go_section(Section::General);

    // Meeting row, type a new shortcut.
    app.settings_key(press(KeyCode::Down));
    app.settings_key(press(KeyCode::Char('e')));
    app.buffer.clear();
    type_in(&mut app, "ctrl+cmd+r");
    let want = Shortcut::parse("ctrl+cmd+r").unwrap();
    assert_eq!(shortcuts.get(Action::Meeting), Some(want));
    assert_eq!(Config::load(Some(&cfg_path)).unwrap().meeting.hotkey, "ctrl+cmd+r");

    // A modifier on its own is refused for meetings.
    app.set_shortcut(Action::Meeting, Shortcut::parse("fn").ok());
    assert_eq!(shortcuts.get(Action::Meeting), Some(want));

    // Recording one by pressing it: the key listener delivers what was pressed.
    app.settings_key(press(KeyCode::Enter));
    assert!(shortcuts.capturing());
    let f5 = Shortcut::parse("f5").unwrap();
    assert!(shortcuts.deliver_capture(Some(f5)));
    while let Ok(m) = rx.try_recv() {
        app.on_msg(m);
    }
    assert_eq!(shortcuts.get(Action::Meeting), Some(f5));
    assert!(app.capturing.is_none());

    // Off, and back to the default.
    app.settings_key(press(KeyCode::Char('x')));
    assert_eq!(shortcuts.get(Action::Meeting), None);
    assert_eq!(Config::load(Some(&cfg_path)).unwrap().meeting.hotkey, "");
    app.settings_key(press(KeyCode::Char('d')));
    assert_eq!(shortcuts.get(Action::Meeting), Shortcut::parse("ctrl+option+m").ok());

    // Toggles save too.
    app.settings_key(press(KeyCode::End)); // Sounds
    app.settings_key(press(KeyCode::Enter));
    assert!(!Config::load(Some(&cfg_path)).unwrap().dictation.sounds);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_my_voice_cycles_and_saves() {
    let dir = temp_dir("only-me");
    let cfg_path = dir.join("config.toml");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, Some(cfg_path.clone()));
    app.go_section(Section::General);
    let row = app.setting_rows().iter().position(|r| r.label == "Only my voice").expect("the row is there");
    app.rows_sel[Section::General.index()] = row;
    let mut term = Terminal::new(TestBackend::new(110, 34)).unwrap();
    let text = draw(&mut app, &mut term, "110-only-my-voice");
    assert!(text.contains("normal: drops voices 12 dB quieter"), "{text}");

    let mut seen = Vec::new();
    for _ in 0..4 {
        app.settings_key(press(KeyCode::Enter));
        let saved = Config::load(Some(&cfg_path)).unwrap().dictation;
        seen.push(if saved.only_my_voice { saved.background_db.to_string() } else { "off".into() });
    }
    assert_eq!(seen, ["18", "off", "8", "12"], "normal, gentle, off, strict, normal");

    app.go_section(Section::You);
    assert!(app.setting_rows().iter().any(|r| r.label == "Your voice" && r.act == settings::Act::MyVoice));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn you_saves_name_spellings_and_a_heard_name() {
    let dir = temp_dir("you");
    let cfg_path = dir.join("config.toml");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, Some(cfg_path.clone()));
    app.go_section(Section::You);

    app.settings_key(press(KeyCode::Enter)); // Your name
    type_in(&mut app, "Kshitij");
    assert_eq!(app.cfg.meeting.my_name, "Kshitij");
    assert_eq!(crate::config::live_or(&app.cfg).meeting.my_name, "Kshitij");
    assert_eq!(app.rows_sel[Section::You.index()], 2, "the next step, testing the name, is selected");

    app.rows_sel[Section::You.index()] = 1;
    app.settings_key(press(KeyCode::Enter)); // Also heard as
    type_in(&mut app, "Shitij, क्षितिज");

    // The name test heard something else: whisp asks, y adds it.
    app.on_msg(Msg::NameHeard(Ok("Kshitiz".into())));
    assert!(matches!(app.name_test, NameTest::Idle), "close spellings are already caught");
    app.on_msg(Msg::NameHeard(Ok("Chitty".into())));
    assert!(matches!(app.name_test, NameTest::Ask(_)));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let text = draw(&mut app, &mut term, "100-ask-name");
    assert!(text.contains("Chitty"));
    app.ask_key(press(KeyCode::Char('y')));
    let saved = Config::load(Some(&cfg_path)).unwrap();
    assert_eq!(saved.meeting.my_name, "Kshitij");
    assert_eq!(saved.meeting.name_heard_as, vec!["Shitij", "क्षितिज", "Chitty"]);

    // Toggles and cycles.
    app.rows_sel[Section::You.index()] = 3;
    app.settings_key(press(KeyCode::Enter));
    assert!(!Config::load(Some(&cfg_path)).unwrap().meeting.alert_on_name);
    app.rows_sel[Section::You.index()] = 4;
    app.settings_key(press(KeyCode::Enter));
    assert_eq!(Config::load(Some(&cfg_path)).unwrap().meeting.catch_up_minutes, 10);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn dictionary_adds_edits_and_removes() {
    let dir = temp_dir("dict");
    let cfg_path = dir.join("config.toml");
    std::fs::write(&cfg_path, "# mine\n[meeting]\nmy_name = \"K\"\n").unwrap();
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, Some(cfg_path.clone()));
    app.go_section(Section::Dictionary);

    app.settings_key(press(KeyCode::Char('a')));
    type_in(&mut app, "Kubernetes, Bedrock, kubernetes");
    assert_eq!(app.cfg.dictation.words, vec!["Kubernetes", "Bedrock"], "duplicates are skipped");
    app.settings_key(press(KeyCode::Char('r')));
    type_in(&mut app, "cube control = kubectl");
    app.settings_key(press(KeyCode::Char('r')));
    type_in(&mut app, "not a replacement");
    assert_eq!(app.cfg.dictation.replacements.len(), 1, "a line without = is refused");

    let saved = Config::load(Some(&cfg_path)).unwrap();
    assert_eq!(saved.dictation.words, vec!["Kubernetes", "Bedrock"]);
    assert_eq!(saved.dictation.replacements["cube control"], "kubectl");
    assert_eq!(saved.meeting.my_name, "K", "the rest of the file is kept");
    assert!(std::fs::read_to_string(&cfg_path).unwrap().starts_with("# mine"));

    // Rows: Kubernetes, Bedrock, + Add words, cube control, + Add a replacement.
    app.rows_sel[Section::Dictionary.index()] = 3;
    app.settings_key(press(KeyCode::Enter));
    assert_eq!(app.buffer, "cube control = kubectl");
    app.buffer.clear();
    type_in(&mut app, "cube cuddle -> kubectl");
    assert!(!app.cfg.dictation.replacements.contains_key("cube control"));
    assert_eq!(app.cfg.dictation.replacements["cube cuddle"], "kubectl");
    app.rows_sel[Section::Dictionary.index()] = 0;
    app.settings_key(press(KeyCode::Char('x')));
    assert_eq!(app.cfg.dictation.words, vec!["Bedrock"]);
    assert_eq!(Config::load(Some(&cfg_path)).unwrap().dictation.words, vec!["Bedrock"]);

    let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
    app.go(Screen::Settings);
    let text = draw(&mut app, &mut term, "110-dictionary");
    assert!(text.contains("Bedrock") && text.contains("cube cuddle") && text.contains("kubectl"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn palette_finds_and_runs_commands() {
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    cfg.meeting.notes_dir = temp_dir("palette");
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg.clone(), None);
    app.overlay = Some(Overlay::Palette { query: "dict".into(), sel: 0 });
    let items = app.palette_items();
    assert_eq!(items[0].cmd, Cmd::Section(Section::Dictionary), "best match first: {}", items[0].title);
    app.overlay = None;
    app.run_cmd(items[0].cmd.clone());
    assert_eq!((app.screen, app.section), (Screen::Settings, Section::Dictionary));

    app.overlay = Some(Overlay::Palette { query: "add words".into(), sel: 0 });
    let cmd = app.palette_items()[0].cmd.clone();
    assert_eq!(cmd, Cmd::AddWords);
    app.run_cmd(cmd);
    assert_eq!(app.input, Input::DictWord(None), "typing words starts right away");
    assert!(app.overlay.is_none());

    app.input = Input::None;
    app.overlay = Some(Overlay::Palette { query: String::new(), sel: 0 });
    assert!(app.palette_items().iter().all(|i| i.group != "Switch"), "switches wait for a query");
    app.run_cmd(Cmd::Quit);
    assert!(app.quit);
    std::fs::remove_dir_all(&cfg.meeting.notes_dir).unwrap();
}

#[test]
fn heard_names_lose_filler_and_punctuation() {
    assert_eq!(heard_name("Hi, I'm Kshitij."), "Kshitij");
    assert_eq!(heard_name(" क्षितिज। "), "क्षितिज");
    assert_eq!(heard_name("um"), "");
}

#[test]
fn transcript_lines_are_recognised() {
    let l = transcript_line("[01:05] Speaker 2 (hi): ok", "Me").unwrap();
    assert!(l.spans.iter().any(|s| s.content.contains("Speaker 2")));
    assert!(transcript_line("[link] not: a line", "Me").is_none());
    assert_eq!(compact(1234), "1.2k");
    assert_eq!(short_model("global.anthropic.claude-haiku-5-5"), "claude-haiku-5-5");
}

#[test]
fn notes_are_named_from_their_file() {
    let p = PathBuf::from("/n/2026-12-15 1030 Standup call.md");
    assert_eq!(note_parts(&p), ("2026-12-15".into(), "10:30".into(), "Standup call".into(), false));
    let live = PathBuf::from("/n/2026-12-15 1030 Teams.live.md");
    assert!(note_parts(&live).3);
}

#[test]
fn errors_are_shortened() {
    assert_eq!(short_error("a\nb"), "a");
    assert_eq!(short_error(&"x".repeat(500)).len(), 160);
}

#[test]
fn the_agent_screen_lists_and_searches_what_it_did() {
    use crate::agent::activity::{group, Entry, Kind};
    let _live = live_lock();
    let (mut app, _, _) = app_with(Config::default(), None);
    let e = |request: u64, at: &str, kind: Kind, text: &str, detail: &str, error: bool, source: &str| Entry {
        at: format!("2026-12-16T{at}+05:30"),
        request,
        kind,
        text: text.into(),
        detail: detail.into(),
        error,
        source: source.into(),
    };
    app.activity = group(vec![
        e(1, "22:10:02", Kind::Request, "start wakanda", "", false, "key"),
        e(1, "22:10:04", Kind::Step, "project: wakanda", "{\"name\":\"wakanda\"}\n→ found ~/Projects/wakanda (npm run dev)", false, ""),
        e(1, "22:10:05", Kind::Step, "run: npm run dev", "{\"command\":\"npm run dev\",\"background\":true}\n→ started; Local: http://localhost:5173", false, ""),
        e(1, "22:10:09", Kind::Answer, "Wakanda is up on localhost 5173.", "first words after 1.2 s, done in 6.8 s", false, ""),
        e(2, "22:31:40", Kind::Request, "send Asha an email about the pricing deck", "", false, "wake word"),
        e(2, "22:31:43", Kind::Step, "open: outlook", "{\"target\":\"Microsoft Outlook\"}\n→ opened", false, ""),
        e(2, "22:31:47", Kind::Asked, "Send the email to Asha now?", "no", false, ""),
        e(2, "22:31:50", Kind::Answer, "The draft is ready in Outlook; I didn't send it.", "", false, ""),
        e(3, "22:45:00", Kind::Request, "play zara zara", "", false, "whisp window"),
        e(3, "22:45:02", Kind::Step, "ui: YouTube Music", "{\"app\":\"YouTube Music\"}\n→ no window", true, ""),
        e(3, "22:45:03", Kind::Failed, "YouTube Music has no window open", "", true, ""),
    ]);
    // Keep the screen from reading the real file over these.
    app.activity_checked = Instant::now() + Duration::from_secs(3_600);
    app.screen = Screen::Agent;
    let mut term = Terminal::new(TestBackend::new(130, 40)).unwrap();
    let text = draw(&mut app, &mut term, "130-agent");
    assert!(text.contains("Voice agent") && text.contains("Off"), "says it is off:\n{text}");
    assert!(text.contains("play zara zara"), "newest first, selected");
    assert!(text.contains("YouTube Music has no window open"));
    assert!(text.contains("send Asha an email"));

    // A search reaches into a step's output.
    app.agent_key(press(KeyCode::Char('/')));
    for c in "5173".chars() {
        app.on_input_key(press(KeyCode::Char(c)));
    }
    assert_eq!(app.visible_requests().len(), 1);
    let text = draw(&mut app, &mut term, "130-agent-search");
    assert!(text.contains("start wakanda") && text.contains("localhost:5173"), "{text}");
    assert!(!text.contains("play zara zara"));
    app.on_input_key(press(KeyCode::Esc));
    assert_eq!(app.visible_requests().len(), 3);

    // The question it asked and the answer.
    app.agent_key(press(KeyCode::Down));
    let text = draw(&mut app, &mut term, "130-agent-asked");
    assert!(text.contains("Send the email to Asha now?") && text.contains("→ no"), "{text}");

    // Without the agent running underneath, the switch says what to do.
    let mut small = Terminal::new(TestBackend::new(96, 30)).unwrap();
    draw(&mut app, &mut small, "96-agent");
}

#[test]
fn the_agent_takes_a_model_and_a_thinking_setting_from_models() {
    theme::set_true_color(true);
    let dir = temp_dir("agent-model");
    let path = dir.join("config.toml");
    let mut cfg = Config::default();
    cfg.llm.provider = "none".into();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, Some(path.clone()));
    app.models = vec![
        ModelInfo { id: "global.anthropic.claude-haiku-5-5".into(), name: "Claude Haiku 5.5".into(), provider: "Anthropic".into(), kind: "profile" },
        ModelInfo { id: "global.anthropic.claude-sonnet-5-5".into(), name: "Claude Sonnet 5.5".into(), provider: "Anthropic".into(), kind: "profile" },
        ModelInfo { id: "global.openai.gpt-5.6-terra".into(), name: "GPT-5.6 Terra".into(), provider: "OpenAI".into(), kind: "profile" },
        ModelInfo { id: "global.openai.gpt-6.1-sol".into(), name: "GPT-6.1 Sol".into(), provider: "OpenAI".into(), kind: "profile" },
    ];
    app.go(Screen::Settings);
    app.section = Section::Models;
    let mut term = Terminal::new(TestBackend::new(130, 40)).unwrap();
    let before = draw(&mut app, &mut term, "130-models-agent-before");
    assert!(before.contains("Agent") && before.contains("claude-haiku-5-5") && before.contains("Thinking"));
    app.models_state.select(Some(2));
    app.settings_key(press(KeyCode::Char('a')));
    app.settings_key(press(KeyCode::Char('h')));
    let after = draw(&mut app, &mut term, "130-models-agent-after");
    assert!(after.contains("AGENT"), "the table marks the agent's model");
    assert_eq!(app.cfg.agent.model, "global.openai.gpt-5.6-terra");
    assert_eq!(app.cfg.agent.brain, "bedrock");
    assert!(app.cfg.agent.think);
    let saved = Config::load(Some(&path)).unwrap();
    assert_eq!(saved.agent.model, "global.openai.gpt-5.6-terra");
    assert_eq!(saved.agent.brain, "bedrock");
    assert!(saved.agent.think);
    assert_eq!(short_model("global.openai.gpt-5.6-terra"), "gpt-5.6-terra");
    assert_eq!(short_model("global.anthropic.claude-haiku-5-5"), "claude-haiku-5-5");
    assert_eq!(short_model("amazon.nova-lite-v1:0"), "nova-lite-v1:0");
    assert_eq!(short_model("haiku"), "haiku");
}

#[test]
fn a_meeting_is_renamed_from_the_notes_screen() {
    let dir = std::env::temp_dir().join(format!("whisp-ui-rename-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, title) in [("2026-12-15 1000 Teams call 10 00.md", "Teams call 10:00"), ("2026-12-14 0900 Standup.md", "Standup")] {
        std::fs::write(dir.join(file), transcript::note_markdown(title, "2026-12-15 10:00", 5, None, "[00:01] Asha: hi\n")).unwrap();
    }
    let mut cfg = Config::default();
    cfg.meeting.notes_dir = dir.clone();
    let _live = live_lock();
    let (mut app, _, _) = app_with(cfg, None);
    app.reload_notes();
    app.go(Screen::Notes);
    app.select_note(&dir.join("2026-12-15 1000 Teams call 10 00.md"));
    app.start_renaming();
    assert_eq!(app.buffer, "Teams call 10:00", "starts from the title it has");
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let shown = draw(&mut app, &mut term, "rename");
    assert!(shown.contains("Meeting title") && shown.contains("Teams call 10:00"), "{shown}");
    app.buffer = "Pricing for Acme".into();
    app.on_input_key(KeyEvent::from(KeyCode::Enter));
    let now = dir.join("2026-12-15 1000 Pricing for Acme.md");
    assert_eq!(app.selected_note(), Some(now), "still the one selected");
    assert_eq!(app.notes.len(), 2);
}
