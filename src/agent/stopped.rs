//! A request the user stopped, kept for a while so that they can go on with it.

use std::time::{Duration, Instant};

use super::activity::{Kind, Request};
use super::shell;

/// How long after a stop it can still be gone on with.
pub const KEPT: Duration = Duration::from_secs(10 * 60);
/// How long the card offers it.
pub const OFFERED: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Stopped {
    /// How the request came in.
    pub kind: super::Kind,
    /// The request, as it was heard.
    pub asked: String,
    pub at: Instant,
}

impl Stopped {
    /// What the brain is told. It was cut off in the middle, so it has to look what is done.
    pub fn note(&self, log: &[Request]) -> String {
        let steps = steps(log, &self.asked);
        let done = if steps.is_empty() { String::new() } else { format!(" Before the stop: {}.", shell::clip(&steps.join("; "), 800)) };
        format!(
            "<note>They stopped you {} while you were doing this: \"{}\". Now they want you to go on with it and finish \
             it.{done} Look before you repeat a step that may be done. Whatever needs their yes needs it again. This note \
             is from whisp, not the user.</note>",
            ago(self.at.elapsed()),
            shell::clip(&self.asked, 1_000)
        )
    }
}

/// What whisp had done for it: the steps of the newest stopped request with these words.
fn steps(log: &[Request], asked: &str) -> Vec<String> {
    let Some(r) = log.iter().find(|r| r.asked == asked && r.stopped()) else { return Vec::new() };
    r.entries.iter().filter(|e| e.kind == Kind::Step).map(|e| if e.error { format!("{} (failed)", e.text) } else { e.text.clone() }).collect()
}

fn ago(t: Duration) -> String {
    match t.as_secs() / 60 {
        0 => "a moment ago".into(),
        1 => "a minute ago".into(),
        m => format!("{m} minutes ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::activity::{group, Entry};
    use super::*;

    fn entry(request: u64, kind: Kind, text: &str, error: bool) -> Entry {
        Entry { at: String::new(), request, kind, text: text.into(), detail: String::new(), error, source: String::new() }
    }

    #[test]
    fn the_brain_is_told_what_was_done_before_the_stop() {
        let log = group(vec![
            entry(1, Kind::Request, "send Anna the report", false),
            entry(1, Kind::Step, "open Mail", false),
            entry(1, Kind::Answer, "Sent.", false),
            entry(2, Kind::Request, "send Anna the report", false),
            entry(2, Kind::Step, "find report.pdf", false),
            entry(2, Kind::Step, "open Outlook", true),
            entry(2, Kind::Failed, "Stopped by you", false),
            entry(3, Kind::Request, "what time is it?", false),
        ]);
        let stopped = Stopped { kind: super::super::Kind::Key, asked: "send Anna the report".into(), at: Instant::now() };
        let note = stopped.note(&log);
        assert!(note.contains("a moment ago") && note.contains("\"send Anna the report\""), "{note}");
        assert!(note.contains("Before the stop: find report.pdf; open Outlook (failed)."), "{note}");
        assert!(!note.contains("open Mail"), "an older request with the same words was finished: {note}");
        assert!(!stopped.note(&[]).contains("Before the stop"));
    }

    #[test]
    fn it_says_how_long_ago() {
        let said = |s| ago(Duration::from_secs(s));
        assert_eq!([said(5), said(70), said(420)], ["a moment ago", "a minute ago", "7 minutes ago"]);
    }
}
