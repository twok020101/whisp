//! Made-up windows, built the way the apps build theirs.

use super::*;

/// Builds a window from lines indented by depth: `role #id %subrole .class .class "title" d"description" v"value"`.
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
                    ("%", sub) => n.subrole = format!("AX{sub}"),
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
    tree.part(from)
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
fn the_call_clock_is_the_text_inside_it() {
    let w = window(
        r#"
Window "Asha Verma"
  Button #hangup-button "Leave"
  Group #call-duration-custom "00:00"
    Group
      StaticText v"02:41"
"#,
    );
    assert_eq!(teams_window(&w).clock, Some(vec!["02:41".to_owned()]), "its title keeps the time you joined");
    assert_eq!(teams_window(&window("Window\n  Button #hangup-button \"Leave\"")).clock, None);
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

/// The Zoom app 7.2.5 with everyone side by side: nothing it says tells who speaks, but the last
/// tile is theirs. In its other views the same person has a large tile too.
#[test]
fn zooms_last_tile_is_who_speaks() {
    let w = window(
        r#"
Window #zm.meeting.window.main "Zoom Meeting"
  TabGroup d"Alex Lee, No audio connected, Video off"
    Image
    Button d"Alex Lee"
  TabGroup d"Rohan Das, Computer audio unmuted, Video off"
    Image
    Button d"Rohan Das"
  TabGroup d"Asha Verma, Computer audio unmuted, Video off"
    Image
    Button d"Asha Verma"
"#,
    );
    let mut t: Vec<_> = tiles(App::Zoom, &w, "Alex Lee").into_iter().map(|t| (t, BTreeSet::new())).collect();
    assert_eq!(t.len(), 3);
    assert!(t.iter().all(|(t, _)| w.depth(t.node) == 1));
    mark_last(App::Meet, &mut t);
    assert!(t.iter().all(|(_, marks)| marks.is_empty()), "only Zoom's order is known to say this");
    mark_last(App::Zoom, &mut t);
    let last: Vec<&str> = t.iter().filter(|(_, marks)| marks.contains(LAST)).map(|(t, _)| t.person.name.as_str()).collect();
    assert_eq!(last, ["Asha Verma"]);
}

/// While someone shares their screen, the picture and its label are no tiles, and the buttons come
/// after the last tile.
#[test]
fn zooms_last_tile_beside_a_shared_screen() {
    let w = window(
        r#"
Window #zm.meeting.window.main "Zoom Meeting"
  Unknown d"Share content"
  TabGroup d"Alex Lee, No audio connected, Video off"
  TabGroup d"Rohan Das, Computer audio unmuted, Video on"
  TabGroup d"Mei Lin, Computer audio unmuted, Video off"
  Splitter
  Button #MeetingTopBarInfoButton d"Alex Lee's Zoom Meeting"
  Unknown d"Meeting"
  Unknown d"Asha Verma's screen, selected"
"#,
    );
    let mut t: Vec<_> = tiles(App::Zoom, &w, "Alex Lee").into_iter().map(|t| (t, BTreeSet::new())).collect();
    mark_last(App::Zoom, &mut t);
    let seen: Vec<(&str, bool)> = t.iter().map(|(t, marks)| (t.person.name.as_str(), marks.contains(LAST))).collect();
    assert_eq!(seen, [("Alex Lee", false), ("Rohan Das", false), ("Mei Lin", true)]);
}

/// Two talks held in the Zoom app with computer voices, in ms: the turns, and from when on whose
/// tile was last. The first with one person large, the second with everyone side by side.
type Turns = &'static [(&'static str, u64, u64)];
type LastFrom = &'static [(&'static str, u64)];
#[rustfmt::skip]
const ZOOM_TALKS: [(Turns, LastFrom); 2] = [
        (
            &[
                ("Asha Verma", 0, 2089), ("Rohan Das", 2262, 3963), ("Mei Lin", 2829, 3729), ("Asha Verma", 4790, 8139),
                ("Rohan Das", 8882, 10578), ("Mei Lin", 11343, 14762), ("Asha Verma", 14925, 17705), ("Mei Lin", 18089, 20234),
                ("Asha Verma", 20791, 24698), ("Mei Lin", 25535, 26742), ("Asha Verma", 27569, 29320), ("Rohan Das", 29577, 34539),
                ("Mei Lin", 35205, 38690), ("Rohan Das", 39563, 42298), ("Asha Verma", 42773, 47014), ("Mei Lin", 47661, 52663),
                ("Rohan Das", 53066, 57948), ("Mei Lin", 58369, 64191),
            ],
            &[
                ("Asha Verma", 445), ("Rohan Das", 3350), ("Asha Verma", 6035), ("Rohan Das", 9505), ("Mei Lin", 12227),
                ("Asha Verma", 15525), ("Mei Lin", 18434), ("Asha Verma", 21330), ("Mei Lin", 26003), ("Asha Verma", 28730),
                ("Rohan Das", 31438), ("Mei Lin", 35698), ("Rohan Das", 39992), ("Asha Verma", 43305), ("Mei Lin", 48170),
                ("Rohan Das", 53426), ("Mei Lin", 58902),
            ],
        ),
        (
            &[
                ("Asha Verma", 0, 1640), ("Rohan Das", 2186, 6203), ("Asha Verma", 6534, 12386), ("Mei Lin", 8484, 9384),
                ("Mei Lin", 13220, 15379), ("Rohan Das", 13939, 14839), ("Asha Verma", 15965, 20117), ("Rohan Das", 17349, 18249),
                ("Rohan Das", 20495, 25316), ("Mei Lin", 25592, 30806), ("Rohan Das", 31635, 36397), ("Asha Verma", 36731, 39199),
                ("Mei Lin", 39976, 41620), ("Rohan Das", 42188, 44351), ("Mei Lin", 44883, 49213), ("Rohan Das", 49973, 51644),
                ("Mei Lin", 52485, 54880), ("Rohan Das", 55863, 60870),
            ],
            &[
                ("Asha Verma", 616), ("Rohan Das", 3253), ("Asha Verma", 6986), ("Mei Lin", 9961), ("Asha Verma", 12761),
                ("Mei Lin", 15583), ("Rohan Das", 18216), ("Mei Lin", 26333), ("Rohan Das", 32219), ("Asha Verma", 37149),
                ("Mei Lin", 40413), ("Rohan Das", 43266), ("Mei Lin", 45909), ("Rohan Das", 50466), ("Mei Lin", 53486),
                ("Rohan Das", 56514),
            ],
        ),
];

#[test]
fn a_real_zoom_call_by_its_last_tile() {
    use crate::speaking::{decide, other_hands, Lights, Tile as Lit};
    use crate::voices::Turn;
    let names = ["Asha Verma", "Rohan Das", "Mei Lin"];
    let known = Learnt::default().known(App::Zoom);
    for (i, (talk, last_from)) in ZOOM_TALKS.iter().enumerate() {
        for first in [0, 100, 200, 300] {
            let mut lights = Lights::default();
            for at in (first..68_000).step_by(400) {
                let last = last_from.iter().rev().find(|(_, from)| *from <= at).map_or("Mei Lin", |(name, _)| *name);
                let tile = |name: &&str| Lit { name: (*name).to_owned(), marks: (*name == last).then(|| LAST.to_owned()).into_iter().collect() };
                lights.push(at, &names.iter().map(tile).collect::<Vec<_>>());
            }
            let turns: Vec<Turn> =
                talk.iter().map(|(n, start_ms, end_ms)| Turn { start_ms: *start_ms, end_ms: *end_ms, speaker: names.iter().position(|m| m == n).unwrap() }).collect();
            let live: Vec<Option<bool>> = turns.iter().map(|t| lights.who(t.start_ms, t.end_ms, &known).map(|who| who == names[t.speaker])).collect();
            let right = live.iter().filter(|l| **l == Some(true)).count();
            let wrong = live.iter().filter(|l| **l == Some(false)).count();
            // Wrong only where two people talk over each other: a window has one last tile.
            assert!(right >= [17, 13][i] && wrong <= [1, 2][i], "talk {i}, looks from {first}: {live:?}");
            let found = lights.find(&turns, |m| known.iter().any(|(k, _)| k == m)).expect("a mark");
            assert_eq!(found.mark, LAST);
            let (voices, per_turn) = lights.evidence(&turns, &found);
            assert!(other_hands(&turns, &voices, &per_turn).is_empty(), "talk {i}, looks from {first}");
            // In the second, Asha is talked over so much that her name is right but not sure.
            for (v, name) in names.iter().enumerate() {
                assert!(decide(&voices[&v]).is_some_and(|n| n.name == *name && (n.sure || i == 1)), "talk {i}: {voices:?}");
            }
        }
    }
}

/// There is a last tile even when Zoom's order says nothing, so one that never changes names nobody.
#[test]
fn a_last_tile_that_never_changes_names_nobody() {
    use crate::speaking::{Lights, Tile as Lit};
    let known = Learnt::default().known(App::Zoom);
    let look = |last: &str| ["Asha Verma", "Rohan Das"].map(|name| Lit { name: name.to_owned(), marks: (name == last).then(|| LAST.to_owned()).into_iter().collect() });
    let mut lights = Lights::default();
    for at in (0..20_000).step_by(400) {
        lights.push(at, &look("Rohan Das"));
    }
    assert_eq!(lights.who(10_000, 14_000, &known), None);
    for at in (20_000..30_000).step_by(400) {
        lights.push(at, &look("Asha Verma"));
    }
    assert_eq!(lights.who(22_000, 26_000, &known), Some("Asha Verma"));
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

/// The tiles of a real call (December 2026, names made up) as Chrome passes them on: Asha speaks and
/// shows no camera, Rohan spoke before and does. Neither the mark for "don't translate" nor any
/// button is there, and the small bars in the corner are missing.
const MEET_GRID: &str = r#"
WebArea "Meet - abc-defg-hij"
  Group d"Call feature notifications and actions"
    Group
      StaticText v"Asha Verma (Presenting)"
    Button "People"
  Group %LandmarkMain .axUSnc .P9KVBf
    Group .dkjMxf .i8wGAe .iPFm3e
      Group .oZRSLe
        Group .koV58 .Zi94Db
          Group .T4q2od .iPFm3e
            Group .D3ywUe
            Group .qRU4mf .uSECwd
              Group .qg7mD .r6DyN .xm86Be .JBY0Kc .eXUaib .KXY1yb .BlxGDf
          Group .LBDzPb
            Group .p2hjYe .TPpRNe
        Group
          Group .mwFUwe .iPFm3e
          Group .P245vb
          Group .tC2Wod .ACcyyc .iPFm3e .fdKMD
          Group .tTdl5d
          Group .ZY8hPc .iPFm3e
            Group .OFfHfd .urlhDe .vLRPrf .iPFm3e
              Group .XEazBc .adnwBd
                Group
                  StaticText v"Asha Verma"
          Group .lH9pqf .atLQQ .iPFm3e
    Group .dkjMxf .iPFm3e .kssMZb
      Group .oZRSLe
        Group .koV58 .Zi94Db .S7urwe
          Group .LBDzPb
            Group .p2hjYe .TPpRNe
              Video
        Group
          Group .mwFUwe .iPFm3e
          Group .P245vb
          Group .tC2Wod .ACcyyc .iPFm3e .fdKMD .kssMZb .v5h6Xc
          Group .tTdl5d
          Group .ZY8hPc .iPFm3e
            Group .OFfHfd .urlhDe .vLRPrf .iPFm3e
              Group .XEazBc .adnwBd
                Group
                  StaticText v"Rohan Das"
          Group .lH9pqf .atLQQ .iPFm3e .kssMZb
            Group .JHK7jb .Nep7Ue .iPFm3e
    Group
      Group .aGWPv .picrje
        Group .Gt2yUd .xAAdmc
          Group .oZRSLe
            Group .koV58 .Zi94Db
              Group .T4q2od .iPFm3e
              Group .LBDzPb
                Group .p2hjYe .TPpRNe
            Group
              Group .mwFUwe .iPFm3e
              Group .ZY8hPc .eQJ1qd
                Group .OFfHfd .urlhDe .vLRPrf .iPFm3e
                  StaticText v"Alex Lee"
              Button "Reframe"
              Button "Backgrounds and effects"
    Group .dkjMxf .iPFm3e
      Group .tile
        Group
        Group
        Group
        Group
        Group
        Group
        StaticText v"3 others"
    Group .notice
      StaticText v"Your camera is off"
      Button "Turn it on"
  Group d"Captions"
    Group .nMcdL .bj4p3b
      Group .adE6rb
        Image
        Group .KcIKyf .jxFHg
          StaticText v"Asha Verma"
      StaticText v"Rohan, can you take this one"
  Group d"Call controls"
    Button "Turn off microphone (⌘ + d)"
    StaticText v"10:42 AM"
"#;

#[test]
fn meets_plain_grid_has_only_the_names_on_the_tiles() {
    let w = window(MEET_GRID);
    let t = tiles(App::Meet, &w, "Alex Lee");
    let in_main: Vec<Tile> = t.iter().filter(|t| marks(&part(&w, t.node), &t.person.name).contains("class:oZRSLe")).cloned().collect();
    assert_eq!(people(&in_main), vec![("Asha Verma", false, false), ("Rohan Das", false, false), ("Alex Lee", false, true)]);
    assert_eq!(t.iter().map(|t| t.person.name.as_str()).collect::<BTreeSet<_>>(), ["Asha Verma", "Rohan Das", "Alex Lee"].into());
    let (asha, rohan) = (marks_of(&w, &in_main, "Asha Verma"), marks_of(&w, &in_main, "Rohan Das"));
    assert!(asha.contains("class:BlxGDf") && !asha.contains("class:kssMZb"), "the glow is at once, the frame still on who spoke before");
    assert!(rohan.contains("class:kssMZb") && !rohan.contains("class:BlxGDf"));
    let again = in_main.iter().map(|t| again(App::Meet, &part(&w, t.node), t)).collect::<Vec<_>>();
    assert!(again.iter().all(Option::is_some));
}

/// While someone shares their screen, that has a tile too, and buttons with their name.
#[test]
fn what_someone_shares_in_meet_is_not_a_person() {
    let shared = r#"
    Group .dkjMxf .shared
      Group .oZRSLe
        Video
        Button "Unpin Asha Verma's presentation from your main screen"
        Button "More options for Asha Verma’s presentation"
"#;
    let from = MEET_GRID.find("    Group .dkjMxf .i8wGAe").unwrap();
    let w = window(&format!("{}{}{}", &MEET_GRID[..from], shared.trim_start_matches('\n'), &MEET_GRID[from..]));
    let t = tiles(App::Meet, &w, "Alex Lee");
    assert_eq!(t.iter().map(|t| t.person.name.as_str()).collect::<BTreeSet<_>>(), ["Asha Verma", "Rohan Das", "Alex Lee"].into());
    assert!(t.iter().all(|t| !w.nodes[t.node].classes.contains(&"shared".to_owned())));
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

/// "0-5 15.5-17", in seconds.
fn times(s: &str) -> Vec<(u64, u64)> {
    let ms = |t: &str| (t.parse::<f64>().expect(t) * 1_000.0) as u64 + 5_000;
    s.split_whitespace().map(|p| p.split_once('-').map(|(a, b)| (ms(a), ms(b))).expect(p)).collect()
}

/// Two talks held on a real Google Meet call with computer voices on 2026-12-28 (names made up):
/// when each of three people spoke, and when Meet showed their glow and their frame. The second
/// is a quick exchange while someone shares their screen.
const MEET_TALKS: [[(&str, &str, &str, &str); 3]; 2] = [
    [
        (
            "Asha Verma",
            "0-5 15.5-17 26-30 40.2-41.2 50-58 75.3-80",
            "0.1-4.2 4.3-5.1 15.7-17.2 26.2-30.2 40.3-41.5 50.2-54.2 54.3-58.3 75.4-79.5 79.6-80.1",
            "0-6.4 16.5-18.5 27.5-34.4 40.5-42.5 50.5-59.5 75.5-81.5",
        ),
        (
            "Rohan Das",
            "6-11 17.3-18.5 34-40 47.5-49 60.5-66 80.5-82",
            "6.4-9.9 10-10.9 11-11.1 17.7-18.7 34.4-37.9 38-38.9 39-40.2 47.9-49.2 60.9-64.4 64.5-65.4 65.5-66.2 80.9-82.2",
            "6.4-12.5 18.5-19.5 34.4-40.5 48.5-50.5 61.5-70.4 81.5-83.5 88.5-90",
        ),
        (
            "Mei Lin",
            "11.5-15 19-27 41.5-47 58.2-60 70-75 82.5-88",
            "11.9-15.2 19.4-20.1 20.2-26.7 26.8-27.2 41.9-42.6 42.7-47.2 58.6-59.3 59.4-60.2 70.4-71.1 71.2-75.2 82.9-83.6 83.7-88.1",
            "12.5-16.5 19.5-27.5 42.5-48.5 59.5-61.5 70.4-75.5 83.5-88.5",
        ),
    ],
    [
        (
            "Asha Verma",
            "0-3 4.2-8 16.5-20 31.4-32.2 38.3-41 42.2-46",
            "0.1-3.2 4.5-8.3 16.8-20.4 31.7-32.6 38.5-41.3 42.5-46.3",
            "0.1-4.2 5.2-9.2 17.2-21.2 32.3-33.3 39.3-42.3 43.3-47.3",
        ),
        (
            "Rohan Das",
            "8.1-12 13.2-17 26.2-27 32.4-38 46.3-49 54.3-55",
            "8.6-12.2 13.8-17.3 26.7-27.4 32.9-35.9 36-36.4 36.5-37.4 37.5-38.3 46.8-49.3",
            "9.2-13.2 14.2-17.2 27.2-28.2 33.3-39.3 47.3-50.3",
        ),
        (
            "Mei Lin",
            "3.2-4 12.3-13 20.3-26 27.2-31 41.2-42 49.2-54",
            "3.7-4.3 12.8-13.3 20.8-22.8 22.9-23.6 23.7-25.1 25.2-26.3 27.7-30.7 30.8-31.1 31.2-31.3 41.7-42.3 49.7-52.5 52.6-54.3",
            "4.2-5.2 13.2-14.2 21.2-27.2 28.2-32.3 42.3-43.3 50.3-55",
        ),
    ],
];

#[test]
fn a_real_meet_call_by_its_lights() {
    use crate::speaking::{decide, other_hands, Lights, Tile as Lit};
    use crate::voices::Turn;
    for (i, talk) in MEET_TALKS.iter().enumerate() {
        // Everyone with a picture, one with a camera on, everyone with a camera on.
        for cameras in [&[][..], &["Rohan Das"], &["Asha Verma", "Rohan Das", "Mei Lin"]] {
            let mut lights = Lights::default();
            for at in (5_000..97_000).step_by(400) {
                let on = |s: &str| times(s).iter().any(|(a, b)| (*a..*b).contains(&at));
                let tiles: Vec<Lit> = talk
                    .iter()
                    .map(|(name, _, glow, frame)| {
                        let mut marks: BTreeSet<String> = ["class:oZRSLe".to_owned()].into();
                        marks.extend((on(glow) && !cameras.contains(name)).then(|| "class:BlxGDf".to_owned()));
                        marks.extend(on(frame).then(|| "class:kssMZb".to_owned()));
                        Lit { name: (*name).to_owned(), marks }
                    })
                    .collect();
                lights.push(at, &tiles);
            }
            let mut turns: Vec<Turn> = Vec::new();
            for (speaker, (_, said, ..)) in talk.iter().enumerate() {
                turns.extend(times(said).into_iter().map(|(start_ms, end_ms)| Turn { start_ms, end_ms, speaker }));
            }
            turns.sort_by_key(|t| t.start_ms);
            let known = Learnt::default().known(App::Meet);
            let live: Vec<Option<bool>> = turns.iter().map(|t| lights.who(t.start_ms, t.end_ms, &known).map(|who| who == talk[t.speaker].0)).collect();
            assert!(!live.contains(&Some(false)) && live.iter().filter(|l| l.is_none()).count() <= 1, "talk {i}, cameras {cameras:?}: {live:?}");
            let found = lights.find(&turns, |m| known.iter().any(|(k, _)| k == m)).expect("a mark");
            let (voices, per_turn) = lights.evidence(&turns, &found);
            assert!(other_hands(&turns, &voices, &per_turn).is_empty(), "talk {i}, cameras {cameras:?}");
            for (v, (name, ..)) in talk.iter().enumerate() {
                assert!(decide(&voices[&v]).is_some_and(|n| n.name == *name && n.sure), "talk {i}, cameras {cameras:?}: {voices:?}");
            }
        }
    }
}

/// Tiles as a guest sees them, everyone's camera off: real ones, with other names and shorter
/// class lists. Rohan speaks. The own tile has no outline.
const TEAMS_GUEST: &str = r#"
WebArea "Meeting | Microsoft Teams"
  Group
    MenuItem "Copy link"
      Group
        StaticText v"Copy link"
  Button #microphone-button "Unmute mic"
  Button #hangup-button "Leave"
  Group %LandmarkMain "Shared content view"
    Group
      MenuItem "Mei Lin Unverified"
        Group .___1jy157x
          Group .fui-Primitive .bkg_MeiLin
            Group %EmptyGroup
              Image d"/svg+xml;base64"
            Group
              Group
                StaticText v"Mei Lin"
              Group %EmptyGroup "Unverified" d"Unverified"
            Group %EmptyGroup .fui-Flex .___1ikhnuj .f1429bq1
      MenuItem "Rohan Das Unverified"
        Group .___1jy157x
          Group .fui-Primitive .bkg_RohanDas
            Group
              Group
                StaticText v"Rohan Das"
              Group %EmptyGroup "Unverified" d"Unverified"
            Group %EmptyGroup .fui-Flex .vdi-frame-occlusion .___lrjjjw0
      MenuItem "Asha Verma"
        Group .___1jy157x
          Group .fui-Primitive .bkg_AshaVerma
            Group
              Group
                StaticText v"Asha Verma"
            Group %EmptyGroup .fui-Flex .___1ikhnuj .f1429bq1
      MenuItem "Alex Lee"
        Group .___1jy157x
          Group .fui-Primitive .bkg_AlexLee
            Group
              Group
                StaticText v"Alex Lee"
      MenuItem "More options"
        Image d"More"
"#;

#[test]
fn a_guests_view_of_teams() {
    let w = window(TEAMS_GUEST);
    let t = tiles(App::TeamsWeb, &w, "Alex Lee");
    assert_eq!(people(&t), vec![("Mei Lin", false, false), ("Rohan Das", false, false), ("Asha Verma", false, false), ("Alex Lee", false, true)]);
    assert!(t.iter().all(|t| !t.mute_known));
    let ring = "class:vdi-frame-occlusion";
    assert!(marks_of(&w, &t, "Rohan Das").contains(ring) && !marks_of(&w, &t, "Mei Lin").contains(ring));
    for t in &t {
        assert_eq!(again(App::TeamsWeb, &part(&w, t.node), t).as_ref(), Some(t));
        let kept = marks(&part(&w, t.node), &t.person.name);
        assert!(!kept.iter().any(|m| m.contains("bkg_")), "a class with their name in it: {kept:?}");
    }
    assert_eq!(again(App::TeamsWeb, &part(&w, t[0].node), &t[1]), None, "the tile is someone else's now");
}

/// The same call as its host sees it.
#[test]
fn a_hosts_view_of_teams() {
    let w = window(
        r#"
WebArea "Meeting | Microsoft Teams"
  Group %LandmarkMain
    MenuItem "Myself video, Asha Verma, Unmuted, Has context menu"
      Group
        StaticText v"Asha Verma"
    MenuItem "Rohan Das (Guest), Context menu is available"
      Group
        StaticText v"Rohan Das"
    MenuItem "Alex Lee (Guest), muted, Context menu is available"
      Group
        StaticText v"Alex Lee"
"#,
    );
    let t = tiles(App::TeamsWeb, &w, "Asha Verma");
    assert_eq!(people(&t), vec![("Asha Verma", false, true), ("Rohan Das", false, false), ("Alex Lee", true, false)]);
    assert!(t.iter().all(|t| t.mute_known));
}

/// Two talks held in a real Teams call with computer voices, in ms: who spoke, from when to when,
/// and from when to when the ring was on their tile.
type RingTurn = (&'static str, u64, u64, u64, u64);
const TEAMS_TALKS: [&[RingTurn]; 2] = [
    &[
        ("Asha Verma", 0, 2089, 1172, 4200),
        ("Rohan Das", 2262, 3963, 3185, 6222),
        ("Mei Lin", 2829, 3729, 4205, 6225),
        ("Asha Verma", 4790, 8139, 6222, 10246),
        ("Rohan Das", 8882, 10578, 10239, 13258),
        ("Mei Lin", 11343, 14762, 12252, 17277),
        ("Asha Verma", 14925, 17705, 16272, 20295),
        ("Mei Lin", 18089, 20234, 19288, 22305),
        ("Asha Verma", 20791, 24698, 21300, 27320),
        ("Mei Lin", 25535, 26742, 26315, 29335),
        ("Asha Verma", 27569, 29320, 28326, 31345),
        ("Rohan Das", 29577, 34539, 30340, 36366),
        ("Mei Lin", 35205, 38690, 36371, 41390),
        ("Rohan Das", 39563, 42298, 40385, 44411),
        ("Asha Verma", 42773, 47014, 43402, 49436),
        ("Mei Lin", 47661, 52663, 48428, 55471),
        ("Rohan Das", 53066, 57948, 54458, 60499),
        ("Mei Lin", 58369, 64191, 59487, 66691),
    ],
    &[
        ("Asha Verma", 0, 1640, 1305, 4323),
        ("Rohan Das", 2186, 6203, 3320, 8340),
        ("Asha Verma", 6534, 12386, 7335, 14377),
        ("Mei Lin", 8484, 9384, 9347, 11358),
        ("Mei Lin", 13220, 15379, 14383, 17419),
        ("Rohan Das", 13939, 14839, 15388, 17415),
        ("Asha Verma", 15965, 20117, 17415, 22456),
        ("Rohan Das", 17349, 18249, 18430, 20441),
        ("Rohan Das", 20495, 25316, 21446, 27480),
        ("Mei Lin", 25592, 30806, 26471, 33505),
        ("Rohan Das", 31635, 36397, 32495, 38523),
        ("Asha Verma", 36731, 39199, 37516, 41542),
        ("Mei Lin", 39976, 41620, 40536, 43562),
        ("Rohan Das", 42188, 44351, 43559, 46572),
        ("Mei Lin", 44883, 49213, 45570, 51584),
        ("Rohan Das", 49973, 51644, 50579, 53599),
        ("Mei Lin", 52485, 54880, 53604, 57617),
        ("Rohan Das", 55863, 60870, 56612, 63370),
    ],
];

#[test]
fn a_real_teams_call_by_its_rings() {
    use crate::speaking::{decide, other_hands, Lights, Tile as Lit};
    use crate::voices::Turn;
    let names = ["Asha Verma", "Rohan Das", "Mei Lin"];
    let known = Learnt::default().known(App::TeamsWeb);
    for (i, talk) in TEAMS_TALKS.iter().enumerate() {
        // Whenever the looks fall.
        for first in [0, 100, 200, 300] {
            let mut lights = Lights::default();
            for at in (first..68_000).step_by(400) {
                let lit = |name: &str| talk.iter().any(|(n, _, _, on, off)| *n == name && (*on..*off).contains(&at));
                let tile = |name: &&str| Lit { name: (*name).to_owned(), marks: lit(name).then(|| "class:vdi-frame-occlusion".to_owned()).into_iter().collect() };
                lights.push(at, &names.iter().map(tile).collect::<Vec<_>>());
            }
            let turns: Vec<Turn> =
                talk.iter().map(|(n, start_ms, end_ms, ..)| Turn { start_ms: *start_ms, end_ms: *end_ms, speaker: names.iter().position(|m| m == n).unwrap() }).collect();
            let live: Vec<Option<bool>> = turns.iter().map(|t| lights.who(t.start_ms, t.end_ms, &known).map(|who| who == names[t.speaker])).collect();
            let right = live.iter().filter(|l| **l == Some(true)).count();
            assert!(!live.contains(&Some(false)) && right >= 14, "talk {i}, looks from {first}: {live:?}");
            let found = lights.find(&turns, |m| known.iter().any(|(k, _)| k == m)).expect("a mark");
            let (voices, per_turn) = lights.evidence(&turns, &found);
            assert!(other_hands(&turns, &voices, &per_turn).is_empty(), "talk {i}, looks from {first}");
            for (v, name) in names.iter().enumerate() {
                assert!(decide(&voices[&v]).is_some_and(|n| n.name == *name && n.sure), "talk {i}: {voices:?}");
            }
        }
    }
}
