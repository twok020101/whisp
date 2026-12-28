//! How to write the mail that was asked for: a short guide for the kind of mail it is, given to
//! the model together with the request. It costs no extra turn, and only what fits is sent.

/// What holds for every mail.
const ALWAYS: &str = "Write it in this user's name, in the language they asked in or the one of the mail they answer. \
Subject: what it is about in 3 to 8 words, never \"Update\" or \"Quick question\". First sentence: the point (what you \
need, decided or are telling them); the background comes after it. One matter per paragraph, two or three sentences \
each, a list only for three or more separate items. Say who does what by when, with the real date. End with the one \
thing you want back, if any. Use only what the user said, what is on screen and what you know: never make up a reason, \
a date, a number or a promise. If something is missing that the mail can't do without, ask for it in one short \
question; otherwise write around it, and leave no placeholders like [date]. Plain words, no \"I hope this finds you \
well\", no \"kindly do the needful\", no apology that wasn't asked for. As formal as they are with that person: \"Hi \
Asha,\" to a colleague, \"Dear Mr Rao,\" to a customer or someone senior they don't know. Close with a short sign-off and \
their first name, unless their mail app adds a signature. What you know about how they write goes before all of this.";

/// (words that name this kind of mail, how it goes)
const KINDS: &[(&[&str], &str)] = &[
    (
        &["reply", "respond", "answer", "write back", "get back to"],
        "A reply: answer every question the mail asks, in its order, starting with the one that matters most. Don't repeat their mail to them. Their yes or no comes first, the condition after it.",
    ),
    (
        &["follow up", "following up", "remind", "reminder", "chase", "nudge", "status", "any update"],
        "A follow-up: name what is open and since when, say what waits on it, and ask for one thing by a date. Friendly, no reproach, and no \"just checking in\". Four sentences at most.",
    ),
    (
        &["decline", "say no", "turn down", "reject", "refuse", "can't make it", "cannot make it", "won't be able"],
        "A no: say it in the first two sentences, clearly and kindly, with the reason only if the user gave one. Offer another way or time only if they said so.",
    ),
    (
        &["late", "delay", "delayed", "slip", "slipped", "postpone", "push the", "move the deadline", "extension"],
        "A delay: the new date first, then what caused it in one sentence without excuses, then what happens until then and what it changes for them.",
    ),
    (
        &["sorry", "apologize", "apologise", "apology"],
        "An apology: say what went wrong and that it was yours, once. Then what is fixed and what stops it from happening again. No explaining away.",
    ),
    (
        &["meeting", "meet", "schedule", "call with", "catch up", "invite", "slot"],
        "A meeting request: what it should decide or settle, how long, and two or three times to choose from if the user gave any. Say what to bring or read before it.",
    ),
    (
        &["escalate", "escalation", "blocked", "blocker", "urgent"],
        "An escalation: what is stuck, what it costs and by when, what was tried, and the one decision or help needed from this person. Facts only, nobody blamed.",
    ),
    (
        &["leave", "day off", "days off", "sick", "vacation", "holiday", "out of office", "wfh", "work from home"],
        "A leave request or notice: the dates in the first sentence, who covers what if the user said so, and how to reach them if they want to be reached. A reason only if they gave one. Three or four sentences.",
    ),
    (
        &["thank", "thanks", "appreciate", "congratulate", "congratulations"],
        "Thanks or praise: name the exact thing they did and what it made possible. Two or three sentences, no request tacked on.",
    ),
    (
        &["introduce", "intro ", "introduction"],
        "An introduction: who each of them is in one sentence, why they should talk, and who takes the next step.",
    ),
    (
        &["summary", "summarize", "summarise", "minutes", "recap", "handover", "hand over", "progress", "weekly"],
        "An update: the result in one sentence, then what is done, what comes next with dates and names, and what is at risk. Numbers rather than adjectives.",
    ),
    (
        &["approve", "approval", "sign off", "permission", "budget"],
        "An approval request: what exactly to approve, what it costs and what it brings, the date it is needed by, and what happens without it. Easy to answer with \"approved\".",
    ),
];

/// The guide for this request, when it asks for a mail to be written.
pub fn for_request(text: &str) -> Option<String> {
    if !asks_for_mail(text) {
        return None;
    }
    let said = format!(" {} ", text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" "));
    let fits: Vec<&str> = KINDS.iter().filter(|(names, _)| names.iter().any(|n| said.contains(&format!(" {n}")))).map(|(_, how)| *how).take(2).collect();
    let kind = if fits.is_empty() { String::new() } else { format!("\n{}", fits.join("\n")) };
    Some(format!("<how_to_write>\n{ALWAYS}{kind}\n</how_to_write>\n"))
}

/// "Write a mail to…", "reply to this email", "email Asha that…", "mail likho".
fn asks_for_mail(text: &str) -> bool {
    let words = super::words(text);
    let has = |all: &[&str]| words.iter().any(|w| all.contains(&w.as_str()));
    let mail = has(&["mail", "email", "मेल", "ईमेल"]);
    let write = has(&[
        "write", "draft", "compose", "send", "reply", "respond", "answer", "forward", "prepare", "follow", "remind", "tell", "ask", "decline", "likho", "bhejo", "लिखो", "भेजो",
    ]);
    // "Email Asha that the build is ready": the word itself is what to do.
    let itself = words.iter().take(4).any(|w| w == "email" || w == "mail") && words.len() >= 4 && has(&["that", "about", "saying", "to"]) && !has(&["open", "find", "check", "read", "show", "any", "what", "how"]);
    mail && (write || itself)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mail_to_write_brings_the_guide_for_its_kind() {
        let guide = for_request("Draft an email to Priya that the release slipped to Friday").unwrap();
        assert!(guide.contains("the new date first") && !guide.contains("An apology"), "{guide}");
        let reply = for_request("reply to this mail that Friday works").unwrap();
        assert!(reply.contains("answer every question"));
        let plain = for_request("Email Asha about the new laptops").unwrap();
        assert!(plain.starts_with("<how_to_write>") && plain.lines().count() == 3, "{plain}");
        assert!(for_request("मेल लिखो Asha को").is_some());
    }

    #[test]
    fn other_requests_bring_nothing() {
        for other in ["open my mail", "how many unread emails do I have", "find the email from Asha", "play tum hi ho", "message Asha on Teams saying hi", "check my email", "write a note about lunch"] {
            assert!(for_request(other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_guide_stays_short() {
        assert!(for_request("reply to the mail, remind them, say sorry, thank them").unwrap().len() < 2_600);
    }
}
