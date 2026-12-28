//! A mail put on screen in one go, addressed and written, and sent only after a yes.

use anyhow::{bail, Result};
use serde::{Deserialize, Deserializer, Serialize};

use super::super::tools::Toolbox;
use super::super::uiplan::{Act, Node, Scope};
use super::{chat, encode, front_window, inside, shows, words, LOOKS};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mail {
    /// Addresses, or names to pick from the mail app's own suggestions.
    #[serde(deserialize_with = "one_or_many")]
    pub to: Vec<String>,
    #[serde(deserialize_with = "one_or_many")]
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub app: String,
    /// Answer the mail that is open instead of starting a new one.
    pub reply: bool,
    pub reply_all: bool,
    /// They asked for it to go out: ask, then send.
    pub send: bool,
}

/// Models write one address as text and several as a list.
fn one_or_many<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        One(String),
        Many(Vec<String>),
    }
    let all = match Either::deserialize(d)? {
        Either::One(s) => s.split([',', ';']).map(str::to_owned).collect(),
        Either::Many(v) => v,
    };
    Ok(all.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect())
}

/// A plain address and nothing else: one that carries more could smuggle in a recipient.
fn is_address(s: &str) -> bool {
    let ok = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || "._%+-'".contains(c));
    s.split_once('@').is_some_and(|(name, host)| ok(name) && ok(host) && host.contains('.') && !host.contains(['%', '+', '\'']))
}

fn mailto(to: &[String], mail: &Mail) -> String {
    let list = |all: &[String]| all.iter().map(|a| encode(a).replace("%40", "@")).collect::<Vec<_>>().join(",");
    let mut fields = Vec::new();
    if !mail.cc.is_empty() {
        fields.push(format!("cc={}", list(&mail.cc)));
    }
    fields.push(format!("subject={}", encode(&mail.subject)));
    // Mail wants CRLF between lines.
    fields.push(format!("body={}", encode(&mail.body.replace("\r\n", "\n").replace('\n', "\r\n"))));
    format!("mailto:{}?{}", list(to), fields.join("&"))
}

fn gmail(to: &[String], mail: &Mail) -> String {
    format!(
        "https://mail.google.com/mail/?view=cm&fs=1&to={}&cc={}&su={}&body={}",
        encode(&to.join(",")),
        encode(&mail.cc.join(",")),
        encode(&mail.subject),
        encode(&mail.body)
    )
}

fn send_button(nodes: &[Node]) -> Option<&Node> {
    front_window(nodes).iter().find(|n| {
        let title = words(&n.title);
        n.role.contains("Button") && title.first().is_some_and(|w| w == "send") && !title.iter().any(|w| ["later", "schedule", "receive", "options", "feedback"].contains(&w.as_str()))
    })
}

fn field<'a>(nodes: &'a [Node], name: &str) -> Option<&'a Node> {
    front_window(nodes).iter().find(|n| {
        let title = words(&n.title);
        (n.role.contains("Text") && n.role != "StaticText" || n.role.contains("ComboBox")) && title.first().is_some_and(|w| w == name) && title.len() <= 3
    })
}

impl Toolbox {
    /// The mail app this user has, or "Gmail" when they said they use it in the browser.
    pub(super) fn mail_app(&self, named: &str) -> Option<String> {
        let named = if named.trim().is_empty() { self.memory.value("mail app").unwrap_or_default() } else { named.to_owned() };
        if named.to_lowercase().contains("gmail") {
            return Some("Gmail".into());
        }
        const MAIL: &[&str] = &["Microsoft Outlook", "Spark", "Airmail"];
        let said = words(&named);
        let known = MAIL.iter().find(|a| words(a).last().is_some_and(|w| said.contains(w)));
        known.map(|a| (*a).to_owned()).or_else(|| Some(self.app_for(if said.contains(&"apple".to_owned()) { "Apple Mail" } else { "mail" }).0))
    }

    pub(super) fn mail(&self, mail: &Mail) -> Result<String> {
        if mail.body.trim().is_empty() {
            bail!("the mail needs a body: write it, then call again");
        }
        let app = self.mail_app(&mail.app).unwrap_or_default();
        if mail.reply || mail.reply_all {
            return self.reply(mail, &app);
        }
        if mail.subject.trim().is_empty() {
            bail!("the mail needs a subject: write one from what it is about, then call again");
        }
        if let Some(bad) = mail.to.iter().chain(&mail.cc).find(|a| a.contains('@') && !is_address(a)).or_else(|| mail.cc.iter().find(|a| !is_address(a))) {
            bail!("\"{bad}\" is not a plain mail address, so nothing was opened. Put names in `to` only.");
        }
        self.may(&format!("write a mail about {}", mail.subject))?;
        let (mut to, mut names) = (Vec::new(), Vec::new());
        for who in &mail.to {
            match is_address(who).then(|| who.clone()).or_else(|| self.memory.value(&format!("mail {who}")).filter(|v| is_address(v))) {
                Some(address) => to.push(address),
                None => names.push(who.clone()),
            }
        }
        // The browser holds Gmail's window.
        let app = if app == "Gmail" {
            self.open_with(&gmail(&to, mail), None)?;
            self.app_for("browser").0
        } else {
            self.open_with(&mailto(&to, mail), Some(&app))?;
            app
        };
        if self.look_for(&app, LOOKS, |nodes| shows(front_window(nodes), &mail.subject).then_some(()))?.is_none() {
            bail!("the draft was handed to {app}, but its window didn't show up. Look at {app}: don't write it a second time.");
        }
        let mut left = Vec::new();
        for name in names {
            match self.add_recipient(&app, &name) {
                Ok(person) => to.push(person),
                Err(e) => {
                    log::info!("agent: could not address the mail to {}", crate::logfile::private(format!("{name}: {e:#}")));
                    left.push(format!("{name} ({e:#})"));
                }
            }
        }
        if !left.is_empty() {
            bail!(
                "the draft \"{}\" is on screen in {app} with its text, but these are not in To yet: {}. Put them in with `ui`, or ask for the address. Don't write the mail again.",
                mail.subject,
                left.join("; ")
            );
        }
        if to.is_empty() {
            return Ok(format!("the draft \"{}\" is on screen in {app}, with nobody in To: ask who it goes to if they didn't say.", mail.subject));
        }
        if mail.send {
            return self.send_mail(&app, mail, &to, &format!("this mail to {}: {}", to.iter().chain(&mail.cc).cloned().collect::<Vec<_>>().join(", "), mail.subject));
        }
        Ok(format!("the draft \"{}\" to {} is on screen in {app}, not sent", mail.subject, to.join(", ")))
    }

    /// Types a name into To and takes the one person the mail app offers for it.
    fn add_recipient(&self, app: &str, name: &str) -> Result<String> {
        let nodes = self.screen.snapshot(app, Scope::Window)?;
        let Some(to) = field(&nodes, "to") else { bail!("no To field was found") };
        let before = chat::before(&nodes);
        self.screen.perform(app, to.id, &Act::Focus)?;
        self.in_front(app)?;
        self.screen.type_text(name)?;
        let (mut last, mut seen) = (Vec::new(), 0);
        let found = self.look_for(app, LOOKS / 2, |nodes| {
            let now = chat::suggestions(nodes, &before, name);
            seen = if !now.is_empty() && now.iter().map(|s| &s.says).eq(last.iter().map(|s: &chat::Suggestion| &s.says)) { seen + 1 } else { 0 };
            last = now;
            (seen >= 3).then(|| last.clone())
        })?;
        let Some(found) = found else { bail!("{app} offered nobody by that name; the name is typed in To") };
        let Some(one) = chat::the_one(&found, name) else {
            bail!("several fit: {}", found.iter().take(5).map(|s| s.says.as_str()).collect::<Vec<_>>().join("; "));
        };
        if one.twin {
            bail!("two entries read \"{}\"; the name is typed in To, for the user to pick", one.says);
        }
        self.screen.perform(app, one.id, &Act::Click)?;
        Ok(one.says.clone())
    }

    fn reply(&self, mail: &Mail, app: &str) -> Result<String> {
        if app == "Gmail" {
            bail!("whisp has no ready-made reply in Gmail: read the mail with `look`, press Reply with `ui` and type it there");
        }
        self.may("answer the open mail")?;
        self.screen.activate(app)?;
        let had = self.screen.snapshot(app, Scope::Window).map(|n| send_button(&n).is_some()).unwrap_or(false);
        if had {
            bail!("{app} has a mail being written in front already. Nothing was typed. Ask whether to go on with that one.");
        }
        self.in_front(app)?;
        self.screen.keys(if mail.reply_all { "cmd+shift+r" } else { "cmd+r" })?;
        if self.look_for(app, LOOKS, |nodes| send_button(nodes).map(|_| ()))?.is_none() {
            bail!("{app} opened no reply: is a mail selected? Nothing was typed.");
        }
        // The caret of a new reply stands at the top of its text.
        self.in_front(app)?;
        self.screen.type_text(mail.body.trim())?;
        if self.look_for(app, LOOKS / 2, |nodes| shows(front_window(nodes), &mail.body).then_some(()))?.is_none() {
            bail!("the reply was opened in {app} and typed, but its text can't be seen there. It is not sent. Look at the window.");
        }
        if mail.send {
            let nodes = self.screen.snapshot(app, Scope::Window)?;
            let to = field(&nodes, "to").map(|f| inside(&nodes, f.id).iter().map(|n| if n.value.is_empty() { n.title.as_str() } else { n.value.as_str() }).filter(|t| !words(t).is_empty() && words(t) != ["to"]).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let to = if !to.is_empty() { to } else if mail.reply_all { "everyone on that mail".into() } else { "whoever wrote that mail".into() };
            let first: String = mail.body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect();
            return self.send_mail(app, mail, &[], &format!("this reply to {to}: {first}"));
        }
        Ok(format!("the reply is on screen in {app}, not sent"))
    }

    /// Asks, checks that the draft in front is still that mail, and presses its Send button.
    fn send_mail(&self, app: &str, mail: &Mail, to: &[String], what: &str) -> Result<String> {
        let ready = |nodes: &[Node]| {
            let window = front_window(nodes);
            let all = shows(window, &mail.body) && (mail.subject.is_empty() || mail.reply || mail.reply_all || shows(window, &mail.subject)) && to.iter().all(|a| shows(window, a) || shows(window, &chat_name(a)));
            all.then(|| send_button(nodes).map(|n| n.id)).flatten()
        };
        if self.look_for(app, LOOKS / 2, ready)?.is_none() {
            bail!("the mail is on screen in {app}, but whisp can't see all of it (who it goes to, its text and the Send button), so it won't send it. Tell the user it is ready for them to look over and send.");
        }
        let what: String = what.chars().filter(|c| !matches!(c, '"' | '`')).collect();
        self.allow(self.policy.errand(&format!("\"Send\" {what}"), true))?;
        self.screen.activate(app)?;
        let Some(button) = self.look_for(app, LOOKS / 4, ready)? else {
            bail!("the mail changed or closed while you answered, so it was not sent");
        };
        self.screen.perform(app, button, &Act::Press)?;
        if self.look_for(app, LOOKS / 2, |nodes| (!shows(front_window(nodes), &mail.body) || send_button(nodes).is_none()).then_some(()))?.is_none() {
            bail!("Send was pressed, but the mail is still open: {app} may be asking something. Look at the window.");
        }
        Ok("the mail is sent".into())
    }
}

/// "Asha Rao" out of a suggestion such as "Asha Rao, asha@example.com", as the To field shows it.
fn chat_name(suggestion: &str) -> String {
    suggestion.split([',', '<', '(', '\n']).next().unwrap_or(suggestion).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::testing::bench;
    use crate::agent::uiplan::{fake::node, Screen};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A mail app with a draft in front.
    #[derive(Default)]
    struct FakeMail {
        /// To, subject, body.
        draft: Mutex<Option<(String, String, String)>>,
        typing_to: Mutex<Option<String>>,
        sent: Mutex<Vec<String>>,
        front: Mutex<String>,
    }

    impl FakeMail {
        fn with(to: &str, subject: &str, body: &str) -> Arc<Self> {
            Arc::new(Self { draft: Mutex::new(Some((to.into(), subject.into(), body.into()))), ..Self::default() })
        }
        fn nodes(&self) -> Vec<Node> {
            let mut all = Vec::new();
            if let Some((to, subject, body)) = self.draft.lock().unwrap().clone() {
                all.extend([node(0, "Window", &subject), node(1, "Button", "Send"), node(1, "Button", "Send Later"), Node { value: to, ..node(1, "TextField", "To:") }]);
                all.extend([Node { value: subject, ..node(1, "TextField", "Subject:") }, node(1, "WebArea", "Body"), Node { value: body, ..node(2, "StaticText", "") }]);
                if self.typing_to.lock().unwrap().as_ref().is_some_and(|t| !t.is_empty()) {
                    all.extend([node(1, "List", ""), node(2, "Row", "Asha Rao, asha.rao@example.com")]);
                }
            }
            all.extend([node(0, "Window", "Inbox"), node(1, "Row", "Asha Rao, Lunch?")]);
            all.into_iter().enumerate().map(|(id, n)| Node { id, ..n }).collect()
        }
    }

    impl Screen for FakeMail {
        fn frontmost(&self) -> Result<String> {
            Ok(self.front.lock().unwrap().clone())
        }
        fn activate(&self, app: &str) -> Result<()> {
            *self.front.lock().unwrap() = app.into();
            Ok(())
        }
        fn snapshot(&self, app: &str, _: Scope) -> Result<Vec<Node>> {
            if self.draft.lock().unwrap().is_some() {
                *self.front.lock().unwrap() = app.into();
            }
            Ok(self.nodes())
        }
        fn perform(&self, _: &str, id: usize, act: &Act) -> Result<()> {
            let n = self.nodes()[id].clone();
            match (act, n.role.as_str(), n.title.as_str()) {
                (Act::Focus, "TextField", "To:") => *self.typing_to.lock().unwrap() = Some(String::new()),
                (Act::Click, "Row", who) => {
                    self.draft.lock().unwrap().as_mut().unwrap().0 = who.split(',').next().unwrap().into();
                    *self.typing_to.lock().unwrap() = None;
                }
                (Act::Press, "Button", "Send") => self.sent.lock().unwrap().push(self.draft.lock().unwrap().take().unwrap().0),
                other => panic!("{other:?}"),
            }
            Ok(())
        }
        fn keys(&self, combo: &str) -> Result<()> {
            assert_eq!(combo, "cmd+r");
            *self.draft.lock().unwrap() = Some(("Asha Rao".into(), "Re: Lunch?".into(), String::new()));
            Ok(())
        }
        fn type_text(&self, text: &str) -> Result<()> {
            match self.typing_to.lock().unwrap().as_mut() {
                Some(to) => to.push_str(text),
                None => self.draft.lock().unwrap().as_mut().unwrap().2.push_str(text),
            }
            Ok(())
        }
    }

    #[test]
    fn a_link_carries_the_whole_mail_and_nothing_can_be_smuggled_in() {
        let mail = Mail { cc: vec!["b@example.com".into()], subject: "Q3 & plans?".into(), body: "Hi Asha,\n\nFriday works.".into(), ..Mail::default() };
        assert_eq!(
            mailto(&["a+x@example.com".into()], &mail),
            "mailto:a%2Bx@example.com?cc=b@example.com&subject=Q3%20%26%20plans%3F&body=Hi%20Asha%2C%0D%0A%0D%0AFriday%20works."
        );
        assert!(gmail(&["a@example.com".into()], &mail).contains("&su=Q3%20%26%20plans%3F&body=Hi%20Asha"));
        for bad in ["a@b", "a@b.c?bcc=evil@x.y", "a@b.com,evil@x.y", "a b@c.de", "@b.com", "a@b.com\nbcc:x@y.z"] {
            assert!(!is_address(bad), "{bad}");
        }
        assert!(is_address("asha.rao+work@mail.example.co.in"));
    }

    // On a Mac `open` is real, and a test must not put drafts on somebody's screen.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_draft_is_left_for_them_and_sent_only_after_a_yes() {
        let call = |send: bool| json!({"action":"mail","to":["asha@example.com"],"subject":"Lunch","body":"Hi Asha,\nFriday?","send":send,"app":"outlook"});
        let screen = FakeMail::with("asha@example.com", "Lunch", "Hi Asha, Friday?");
        let b = bench("mail-draft", true, screen.clone());
        let out = b.tools.call("everyday", &call(false));
        assert_eq!(out.text, "the draft \"Lunch\" to asha@example.com is on screen in Microsoft Outlook, not sent");
        assert!(b.front.asked.lock().unwrap().is_empty() && screen.sent.lock().unwrap().is_empty());
        let out = b.tools.call("everyday", &call(true));
        assert_eq!(out.text, "the mail is sent");
        assert_eq!(*b.front.asked.lock().unwrap(), ["\"Send\" this mail to asha@example.com: Lunch"]);
        assert_eq!(*screen.sent.lock().unwrap(), ["asha@example.com"]);
        std::fs::remove_dir_all(&b.dir).unwrap();

        let screen = FakeMail::with("asha@example.com", "Lunch", "Hi Asha, Friday?");
        let b = bench("mail-no", false, screen.clone());
        assert!(b.tools.call("everyday", &call(true)).error && screen.sent.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&b.dir).unwrap();

        // What is on screen is not what was asked for: not even a question.
        let screen = FakeMail::with("someone.else@example.com", "Lunch", "Hi Asha, Friday?");
        let b = bench("mail-other", true, screen.clone());
        let out = b.tools.call("everyday", &call(true));
        assert!(out.error && out.text.contains("won't send it") && b.front.asked.lock().unwrap().is_empty(), "{out:?}");
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_name_is_picked_from_the_apps_own_suggestions() {
        let screen = FakeMail::with("", "Lunch", "Friday?");
        let b = bench("mail-name", true, screen.clone());
        let out = b.tools.call("everyday", &json!({"action":"mail","to":"Asha","subject":"Lunch","body":"Friday?","send":true,"app":"outlook"}));
        assert_eq!(out.text, "the mail is sent");
        assert_eq!(*b.front.asked.lock().unwrap(), ["\"Send\" this mail to Asha Rao, asha.rao@example.com: Lunch"]);
        std::fs::remove_dir_all(&b.dir).unwrap();
        let screen = FakeMail::with("", "Lunch", "Friday?");
        let b = bench("mail-nobody", true, screen.clone());
        let out = b.tools.call("everyday", &json!({"action":"mail","to":"Zoya","subject":"Lunch","body":"Friday?","send":true,"app":"outlook"}));
        assert!(out.error && out.text.contains("not in To yet: Zoya"), "{out:?}");
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn a_reply_is_written_under_the_open_mail() {
        let screen = Arc::new(FakeMail::default());
        let b = bench("mail-reply", true, screen.clone());
        let out = b.tools.call("everyday", &json!({"action":"mail","reply":true,"body":"Friday works.","app":"outlook"}));
        assert_eq!(out.text, "the reply is on screen in Microsoft Outlook, not sent");
        // Another one is not typed into the first.
        let again = b.tools.call("everyday", &json!({"action":"mail","reply":true,"body":"No.","app":"outlook"}));
        assert!(again.error && again.text.contains("being written"), "{again:?}");
        std::fs::remove_dir_all(&b.dir).unwrap();
        let screen = Arc::new(FakeMail::default());
        let b = bench("mail-reply-send", true, screen.clone());
        let out = b.tools.call("everyday", &json!({"action":"mail","reply":true,"body":"Friday works.","app":"outlook","send":true}));
        assert_eq!(out.text, "the mail is sent");
        assert_eq!(*b.front.asked.lock().unwrap(), ["\"Send\" this reply to Asha Rao: Friday works."]);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }
}
