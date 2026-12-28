#!/usr/bin/env python3
"""Made-up office meetings for trying whisp's questions across meetings.
python3 make.py DIR [COUNT]  writes whisp notes into DIR and questions.json beside it.
Everybody and everything in them is invented. Dates count back from today."""
import datetime as dt, json, os, random, sys
out = sys.argv[1]; count = int(sys.argv[2]) if len(sys.argv) > 2 else 40
os.makedirs(out, exist_ok=True); r = random.Random(7); today = dt.date.today()
ME = "Kabir"
SMALL = """Can everyone hear me|Let me share my screen|One second, my network is bad|Okay, going to the next point|I think we covered this last time
Let us take that offline|Sorry, I was on mute|Can you send that on chat|Fine from my side|I will check and come back|Haan, theek hai|Is the recording on
The dashboard is loading slowly today|I raised a ticket for it already|The build is green again|Nobody picked that up yet|We should write it down somewhere
हाँ ठीक है|एक मिनट रुको|मैं देख कर बताता हूँ|चलो अगले पॉइंट पर चलते हैं|यह तो पहले भी हुआ था|Kal tak ho jayega I think|Uska status kya hai|Let us not go into details now
The client was happy with the demo|The tests are flaky on the second machine|I am out on Thursday afternoon|The coffee machine is broken again|We need better release notes in general
I moved the card to review|The budget sheet has a wrong formula somewhere|Someone should own the pricing page copy|My laptop needs a restart|The onboarding video is too long
The vendor call got moved|I will join five minutes late tomorrow|Can we keep this one short|The API returns an empty list sometimes|It works on my machine|The logs are too noisy""".replace("\n", "|").split("|")
PEOPLE = ["Asha Verma", "Rohit Nair", "Meera Iyer", "Farhan Khan", "Priya Shah", "Speaker 2", "Others"]
TITLES = ["Teams call 15:00", "Daily standup", "Teams call 11:30", "Client check-in", "Sprint planning", "Teams call 17:15", "Infra weekly"]
# days back, title, notes, planted turns (each a run of lines said together)
FACTS = [
 (2, "Daily standup", "## Summary\n\n- Payments launch now on 14 January, the security audit is late", [["Kabir|en|Where are we with the payments launch", "Asha Verma|en|The audit firm needs two more weeks so we are launching payments on the fourteenth of January", "Kabir|en|Okay I will tell the client"]]),
 (9, "Daily standup", "## Summary\n\n- Payments launch set for 5 January", [["Asha Verma|en|Payments goes live on the fifth of January if the audit clears"]]),
 (16, "Daily standup", "## Summary\n\n- Payments launch planned for 20 December", [["Rohit Nair|en|We said payments ships on the twentieth of December"]]),
 (3, "Teams call 15:00", "", [["Meera Iyer|hi|इस क्वार्टर का बजट बारह लाख है, उससे ऊपर नहीं जा सकते", "Kabir|en|Twelve lakh including the contractors", "Meera Iyer|en|Yes including contractors"]]),
 (24, "Teams call 11:30", "", [["Others|hi|मार्केटिंग का खर्चा बहुत ज़्यादा है", "Farhan Khan|en|We overspent four lakh on ads in November"]]),
 (5, "Client check-in", "## Action items\n\n- [ ] Send the revised SLA — Kabir, by Friday", [["Priya Shah|en|Northwind wants the uptime promise at ninety nine point nine in the contract", "Kabir|en|I will send the revised SLA by Friday"]]),
 (12, "Teams call 17:15", "", [["Asha?|en|Honestly I would drop the Kafka migration and stay on Postgres", "Rohit Nair|en|Postgres is fine for the next year"]]),
 (30, "Infra weekly", "## Decisions\n\n- Move the queues to Kafka in February", [["Rohit Nair|en|Decision is we move the queues to Kafka in February"]]),
 (6, "Design review", "## Decisions\n\n- Dark mode ships first, the new icons wait", [["Meera Iyer|en|Dark mode first, icons can wait for the next cycle", "Priya Shah|en|The settings page is confusing for new people"], ["Speaker 2|en|I still think the sidebar should collapse by itself"]]),
 (4, "1:1 with Asha", "", [["Asha Verma|en|I would like you to take the interviews from next week", "Kabir|en|Sure, how many are there", "Asha Verma|en|Three for the backend role, and please keep Tuesday free for me"]]),
 (1, "Teams call 11:30", "", [["Farhan Khan|en|The outage on Sunday was an expired certificate, nothing more", "Rohit Nair|hi|सर्टिफिकेट का रिन्यूअल अब ऑटोमैटिक है"]]),
 (20, "Hiring sync", "## Summary\n\n- Backend role open, two offers out", [["Priya Shah|en|We made two offers, one candidate wants to start in March"]]),
 (45, "Vendor call Acme", "", [["Speaker 2|en|Our price for the annual plan is eighteen thousand dollars", "Kabir|en|We were thinking of twelve"]]),
 (38, "Vendor call Bluebird", "", [["Speaker 2|en|The annual licence is eleven thousand dollars with support", "Priya Shah|en|Support in India hours is what we need"]]),
 (33, "Vendor call Corvid", "", [["Others|en|We charge fifteen thousand a year and support is extra"]]),
 (8, "Teams call 15:00", "", [["Rohit Nair|en|Kal client ne bola ki invoice abhi tak nahi mila", "Kabir|en|Finance ko main bol deta hoon"]]),
]
QUESTIONS = [
 # question, words the found lines must hold (all of them), words the answer must hold (each a set of choices), must not
 ("What did Asha tell me recently?", ["launching payments on the fourteenth", "take the interviews", "keep Tuesday free"], [["interview"], ["14", "fourteen"]], []),
 ("When do we launch payments, and how has the date moved?", ["fourteenth of January", "fifth of January", "twentieth of December"], [["14"], ["5"], ["20"]], []),
 ("What is the budget for this quarter?", ["बारह लाख"], [["12", "twelve", "Twelve"]], []),
 ("Why did we have an outage on Sunday?", ["expired certificate"], [["certificate"]], []),
 ("What happened in the design review?", ["Dark mode first", "sidebar should collapse"], [["ark mode"]], []),
 ("Compare what the three vendors wanted per year: Acme, Bluebird and Corvid", ["eighteen thousand", "eleven thousand", "fifteen thousand"], [["18", "ighteen"], ["11", "leven"], ["15", "ifteen"]], []),
 ("Are we moving to Kafka or not?", ["drop the Kafka migration", "move the queues to Kafka"], [["ebruary"], ["Postgres"], ["robably"]], []),
 ("What did I promise Northwind?", ["revised SLA by Friday"], [["SLA"]], []),
 ("What did Rohit say about invoices?", ["invoice abhi tak nahi mila"], [["nvoice"]], []),
 ("How much did we overspend on marketing?", ["overspent four lakh"], [["our lakh", "4 lakh", "4,00,000", "400,000", "₹4"]], []),
 ("What did Speaker 2 want in the design review?", ["sidebar should collapse"], [["idebar"]], []),
 ("Asha ne interviews ke baare mein kya bola?", ["take the interviews"], [["interview", "Interview", "इंटरव्यू"]], []),
 ("बजट कितना है?", ["बारह लाख"], [["12", "बारह"]], []),
 ("What did Vikram say about the launch?", [], [], ["Vikram said"]),
 ("What did we decide about the office move to Pune?", [], [["othing in your meetings"]], []),
]
def stamp(s): return f"{s//3600}:{s//60%60:02}:{s%60:02}" if s >= 3600 else f"{s//60:02}:{s%60:02}"
def meeting(days, title, notes, runs, n):
    at, lines = 5, []
    where = sorted(r.sample(range(8, n - 4), len(runs)))
    cast = r.sample(PEOPLE, 3) + [ME]
    for i in range(n):
        if i in where:
            for l in runs[where.index(i)]:
                who, lang, text = l.split("|"); lines.append(f"[{stamp(at)}] {who} ({lang}): {text}"); at += r.randint(6, 20)
        said = " ".join(r.sample(SMALL, r.randint(1, 4)))
        lines.append(f"[{stamp(at)}] {r.choice(cast)} (en): {said}"); at += r.randint(5, 25)
    day = today - dt.timedelta(days=days); hm = f"{r.randint(10,18)}:{r.choice(['00','15','30','45'])}"
    body = notes or "_No AI notes: the model was unavailable. The transcript is below._"
    md = f"# {title}\n\n_{day} {hm} · {at//60} min · recorded by whisp_\n\n{body}\n\n## Transcript\n\n```text\n" + "\n".join(lines) + "\n```\n"
    open(os.path.join(out, f"{day} {hm.replace(':','')} {title.replace(':', '.')} {days}.md" if os.path.exists(os.path.join(out, f"{day} {hm.replace(':','')} {title}.md")) else f"{day} {hm.replace(':','')} {title}.md"), "w").write(md)
for f in FACTS: meeting(*f, r.randint(90, 220))
for i in range(max(0, count - len(FACTS))):
    notes = r.choice(["", "## Summary\n\n- " + r.choice(SMALL) + "\n- " + r.choice(SMALL)])
    meeting(r.randint(1, 60) if count < 100 else r.randint(1, 700), r.choice(TITLES), notes, [], r.randint(80, 260))
json.dump([dict(q=q, lines=l, answer=a, never=n) for q, l, a, n in QUESTIONS], open(out.rstrip("/") + "-questions.json", "w"), ensure_ascii=False, indent=1)
