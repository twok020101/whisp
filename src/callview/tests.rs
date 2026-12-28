//! Made-up windows, built the way the apps build theirs.

use super::*;

/// Builds a window from lines indented by depth: `role #id .class .class "title" d"description" v"value"`.
fn window(text: &str) -> Tree {
    let mut tree = Tree::default();
    let mut path: Vec<(usize, usize)> = Vec::new();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let depth = l.len() - l.trim_start().len();
        path.retain(|(d, _)| *d < depth);
        let l = l.trim();
        let (head, quoted) = l.split_once(' ').unwrap_or((l, ""));
        let mut n = Node { role: format!("AX{head}"), ..Node::default() };
        let mut rest = quoted.trim();
        while !rest.is_empty() {
            let text_of = |r: &str| r.split('"').next().unwrap_or_default().to_owned();
            if let Some(r) = rest.strip_prefix("d\"") {
                n.description = text_of(r);
                rest = &r[n.description.len() + 1..];
            } else if let Some(r) = rest.strip_prefix("v\"") {
                n.value = text_of(r);
                rest = &r[n.value.len() + 1..];
            } else if let Some(r) = rest.strip_prefix('"') {
                n.title = text_of(r);
                rest = &r[n.title.len() + 1..];
            } else {
                let word = rest.split_whitespace().next().unwrap_or_default();
                match word.split_at(1) {
                    ("#", id) => n.id = id.to_owned(),
                    (".", class) => n.classes.push(class.to_owned()),
                    _ => panic!("{word}"),
                }
                rest = &rest[word.len()..];
            }
            rest = rest.trim_start();
        }
        let id = tree.add(path.last().map(|(_, i)| *i), n);
        path.push((depth, id));
    }
    tree
}

/// The part of a window under one element, as the reader fetches it again.
fn part(tree: &Tree, from: usize) -> Tree {
    let mut out = Tree::default();
    let mut new: BTreeMap<usize, usize> = BTreeMap::new();
    for id in tree.under(from) {
        let parent = tree.nodes[id].parent.and_then(|p| new.get(&p).copied());
        new.insert(id, out.add(parent, tree.nodes[id].clone()));
    }
    out
}

fn people(tiles: &[Tile]) -> Vec<(&str, bool, bool)> {
    tiles.iter().map(|t| (t.person.name.as_str(), t.person.muted, t.person.me)).collect()
}

fn marks_of(tree: &Tree, tiles: &[Tile], name: &str) -> BTreeSet<String> {
    let t = tiles.iter().find(|t| t.person.name == name).expect("their tile");
    marks(&part(tree, t.node), name)
}

const TEAMS_CALL: &str = r#"
Window "Weekly sync"
  Button #hangup-button "Leave"
  Button #microphone-button "Mute mic"
  Group .stage
    Image "Myself video, alex lee (Team, Acme), Muted, Has context menu"
    MenuItem .tile "asha verma (Design, Acme), Context menu is available"
      Group .vdi-frame-occlusion .vdi-occlusion
      Group .avatar
      Group .label
        StaticText v"asha verma (Design, Acme)"
      Group .icons
    MenuItem .tile "rohan das (Design, Acme), muted, Context menu is available"
      Group .vdi-occlusion
      Group .avatar
      Group .label
        StaticText v"rohan das (Design, Acme)"
"#;

#[test]
fn the_tile_much_larger_than_anyone_elses_is_marked() {
    let tile = |name: &str| (Tile { person: Person { name: name.into(), muted: false, me: false }, mute_known: true, node: 0 }, BTreeSet::new());
    let big = |names: &[&str], areas: &[f32]| {
        let mut people: Vec<_> = names.iter().map(|n| tile(n)).collect();
        mark_biggest(&mut people, areas);
        people.iter().map(|(_, m)| m.contains(BIG)).collect::<Vec<_>>()
    };
    assert_eq!(big(&["Asha Verma", "Rohan Das", "Mei Lin"], &[9.0, 9.0, 100.0]), [false, false, true]);
    assert_eq!(big(&["Asha Verma", "Rohan Das"], &[100.0, 90.0]), [false, false], "about as large");
    assert_eq!(big(&["Asha Verma", "Asha Verma", "Rohan Das"], &[100.0, 90.0, 9.0]), [true, false, false], "she is there twice");
    assert_eq!(big(&["Asha Verma"], &[50.0]), [true], "the one tile of a small window");
    assert_eq!(big(&["Asha Verma", "Rohan Das"], &[0.0, 0.0]), [false, false], "sizes not known");
}

#[test]
fn teams_shows_who_is_there_and_who_speaks() {
    let w = window(TEAMS_CALL);
    let t = tiles(App::Teams, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Alex Lee", true, true), ("Asha Verma", false, false), ("Rohan Das", true, false)]);
    let lit = "class:vdi-frame-occlusion";
    assert!(marks_of(&w, &t, "Asha Verma").contains(lit));
    assert!(!marks_of(&w, &t, "Rohan Das").contains(lit), "vdi-occlusion is always there");
    // No name or team among the marks.
    let all: Vec<String> = t.iter().flat_map(|p| marks_of(&w, &t, &p.person.name)).collect();
    assert!(all.iter().all(|m| !["asha", "rohan", "alex", "acme"].iter().any(|n| m.to_lowercase().contains(n))), "{all:?}");
}

#[test]
fn a_teams_window_without_a_call_has_no_people() {
    let w = window(&TEAMS_CALL.replace("#hangup-button", "#x").replace("#microphone-button", "#y"));
    assert!(tiles(App::Teams, &w, "Alex Lee").is_empty());
}

#[test]
fn teams_in_another_language_is_read_by_its_shape() {
    let w = window(
        r#"
Window "Wochentreffen"
  Button #hangup-button "Verlassen"
  MenuItem "Andere Aktionen, Menü"
    Group .a
    Group .b
  MenuItem "Mein Video, alex lee (Team, Acme), Kontextmenü"
    Group .a
    Group .b
      StaticText v"alex lee (Team, Acme)"
    Group .c
  MenuItem "asha verma (Design, Acme), Kontextmenü ist verfügbar"
    Group .vdi-frame-occlusion
    Group .avatar
    Group .label
      StaticText v"asha verma (Design, Acme)"
    Group .icons
  MenuItem "rohan das (Design, Acme), stummgeschaltet, Kontextmenü ist verfügbar"
    Group .a
    Group .avatar
    Group .label
      StaticText v"rohan das (Design, Acme)"
"#,
    );
    let t = tiles(App::Teams, &w, "Someone Else");
    assert_eq!(people(&t), vec![("Alex Lee", false, true), ("Asha Verma", false, false), ("Rohan Das", true, false)]);
}

#[test]
fn a_tile_given_to_someone_else_is_noticed() {
    let w = window(TEAMS_CALL);
    let t = tiles(App::Teams, &w, "Alex Lee");
    let asha = t.iter().find(|t| t.person.name == "Asha Verma").unwrap();
    let now = again(App::Teams, &part(&w, asha.node), asha).expect("still hers");
    assert!(!now.person.muted && now.node == asha.node);
    let other = window(&TEAMS_CALL.replace("asha verma", "mei lin"));
    assert_eq!(again(App::Teams, &part(&other, asha.node), asha), None);
    let muted = window(&TEAMS_CALL.replace("asha verma (Design, Acme), Context", "asha verma (Design, Acme), muted, Context"));
    assert!(again(App::Teams, &part(&muted, asha.node), asha).unwrap().person.muted);
}

#[test]
fn teams_captions_and_sharing() {
    let w = window(
        r#"
Window "Weekly sync"
  Button #hangup-button "Leave"
  Group "Live Captions"
    Group
      Group
        StaticText v"asha verma (Design, Acme)"
        StaticText v"Stop sharing the old deck."
      Group
        StaticText v"rohan das (Design, Acme)"
        StaticText v"Right."
"#,
    );
    let t = teams_window(&w);
    assert!(t.in_call && !t.sharing, "what is said is not a button");
    assert_eq!(
        t.captions.unwrap(),
        vec![("asha verma (Design, Acme)".to_owned(), "Stop sharing the old deck.".to_owned()), ("rohan das (Design, Acme)".to_owned(), "Right.".to_owned())]
    );
    assert!(teams_window(&window("Window\n  Button \"Stop sharing\"")).sharing);
    assert!(teams_window(&window("Window\n  Button #stop-presenting-button \"Beenden\"")).sharing);
    assert_eq!(teams_window(&window("Window \"Chat\"")), TeamsWindow::default());
}

#[test]
fn zoom_says_who_speaks_in_words() {
    let w = window(
        r#"
Window "Zoom Meeting"
  Button "Mute, currently unmuted"
  Group
    TabGroup d"Alex Lee(Me), Computer audio muted, Video off"
    TabGroup d"Asha Verma, Computer audio unmuted, Video off, active speaker"
    TabGroup d"Rohan Das (Guest), Computer audio muted"
    TabGroup d"Mei Lin, No Audio Connected"
"#,
    );
    let t = tiles(App::Zoom, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Alex Lee", true, true), ("Asha Verma", false, false), ("Rohan Das", true, false), ("Mei Lin", false, false)]);
    assert!(marks_of(&w, &t, "Asha Verma").contains("says:active speaker"));
    assert!(!marks_of(&w, &t, "Rohan Das").contains("says:active speaker"));
}

const MEET: &str = r#"
WebArea "Meet - Weekly sync"
  Group .main
    Group .oZRSLe .a1
      Group .bars .x3
      Group .notranslate
        StaticText v"Asha Verma"
      Button "Pin Asha Verma to your main screen"
      Button "More options for Asha Verma"
    Group .oZRSLe .a1
      Group .bars
      Group .notranslate
        StaticText v"Rohan Das"
      Button "More options for Rohan Das"
    Group .oZRSLe
      Group .notranslate
        StaticText v"Alex Lee"
      StaticText v"You"
      Button "Pin yourself"
  Group .toolbar
    Button "Turn off microphone (⌘ + d)"
    StaticText v"mic_off"
    StaticText v"10:42 AM"
"#;

#[test]
fn meets_tiles_are_what_is_around_one_name() {
    let w = window(MEET);
    let t = tiles(App::Meet, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Asha Verma", false, false), ("Rohan Das", false, false), ("Alex Lee", false, true)]);
    assert!(t.iter().all(|t| !t.mute_known && w.nodes[t.node].classes.contains(&"oZRSLe".to_owned())), "{t:?}");
    assert!(marks_of(&w, &t, "Asha Verma").contains("class:x3"));
    assert!(!marks_of(&w, &t, "Rohan Das").contains("class:x3"));
}

#[test]
fn alone_with_one_other_person_in_meet() {
    let from = MEET.find("    Group .oZRSLe .a1\n      Group .bars\n").unwrap();
    let to = MEET.find("  Group .toolbar").unwrap();
    let one = format!("{}{}", &MEET[..from], &MEET[to..]);
    let w = window(&one);
    let t = tiles(App::Meet, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Asha Verma", false, false)]);
    assert!(marks_of(&w, &t, "Asha Verma").contains("class:x3"));
}

#[test]
fn slacks_huddle() {
    let w = window(
        r#"
Window "Huddle"
  Group .p-huddle_stage
    Group .p-peer_tile .p-peer_tile--active_speaker
      Button "View Asha Verma's profile"
    Group .p-peer_tile
      Button "View Rohan Das's profile"
      Image d"Muted"
    Group .p-peer_tile
      Button "View Alex Lee (you)'s profile"
"#,
    );
    let t = tiles(App::Slack, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Asha Verma", false, false), ("Rohan Das", true, false), ("Alex Lee", false, true)]);
    let lit = marks_of(&w, &t, "Asha Verma");
    assert!(lit.iter().any(|m| telling(m)), "{lit:?}");
    assert!(!marks_of(&w, &t, "Rohan Das").iter().any(|m| telling(m)));
}

#[test]
fn webex_by_its_labels() {
    let w = window(
        r#"
Window "Webex"
  Button "Mute"
  Group d"Asha Verma, unmuted"
  Group d"Rohan Das, Host, muted"
"#,
    );
    assert_eq!(people(&tiles(App::Webex, &w, "")), vec![("Asha Verma", false, false), ("Rohan Das", true, false)]);
}

#[test]
fn you_are_known_by_one_name_too() {
    let w = window(MEET.replace("StaticText v\"You\"", "StaticText v\"x\"").as_str());
    let me = |me: &str| tiles(App::Meet, &w, me).into_iter().filter(|t| t.person.me).map(|t| t.person.name).collect::<Vec<_>>();
    assert_eq!(me("Alex"), vec!["Alex Lee"]);
    assert_eq!(me("Alex Lee"), vec!["Alex Lee"]);
    assert_eq!(me("Al"), Vec::<String>::new());
    let two = window(&MEET.replace("StaticText v\"You\"", "StaticText v\"x\"").replace("Rohan Das", "Alex Kim"));
    assert!(tiles(App::Meet, &two, "Alex").iter().all(|t| !t.person.me), "which Alex is you can't be told");
}

#[test]
fn telling_marks() {
    for m in ["class:p-peer_tile--active_speaker", "class:is-speaking", "says:active speaker", "class:tile-talking"] {
        assert!(telling(m), "{m}");
    }
    for m in ["class:not-speaking", "class:tile", "says:muted", "class:non-active-speaker"] {
        assert!(!telling(m), "{m}");
    }
    assert_eq!(loggable("says:active speaker"), "says:active speaker");
    assert_eq!(loggable("class:x3"), "class:x3");
    assert!(!loggable("says:on sick leave").contains("sick"));
}

#[test]
fn a_mark_is_remembered_until_the_built_in_one_works_again() {
    let mut l = Learnt::default();
    let mark = |m: &str, fit: f32| Found { mark: m.into(), late_ms: 300, fit };
    assert!(!l.found(App::Teams, &mark("class:vdi-frame-occlusion", 0.9)), "nothing new");
    assert!(l.found(App::Teams, &mark("class:new-ring", 0.7)));
    assert!(!l.found(App::Teams, &mark("class:new-ring", 0.7)), "known already");
    assert_eq!(l.known(App::Teams)[0], ("class:new-ring".to_owned(), 300));
    assert_eq!(l.known(App::Teams).len(), 2, "the built-in one too");
    assert!(l.found(App::Teams, &mark("class:vdi-frame-occlusion", 0.9)));
    assert_eq!(l.known(App::Teams).len(), 1);
    assert!(!l.found(App::Slack, &mark("class:weak", 0.4)));
    assert!(!l.found(App::Meet, &mark("class:x3", 0.9)) && !l.found(App::Zoom, &mark("says:asha is late", 0.9)));
}
