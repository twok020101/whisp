# How the agent hears only you

Dictation starts when you hold a key, so whisp knows you are the one speaking. The agent also
listens on its own: for its name, for a follow-up after it answers, for a yes or no. In an
office those moments are full of other people. This page says how whisp tells your words from
theirs, when it decides you have finished, what colleagues' talk can and cannot do, how well that
works in tests, and what it does not do yet.

The listening described here has not run in a real office yet. The numbers come from a simulated
one.

## What Wispr Flow and others do

Wispr Flow is push to talk with a cloud model trained on quiet and noisy speech. Its own guide
says a whisper works when the microphone is close, and to prefer a built-in or wired microphone
over Bluetooth. It does not separate speakers; the key press and a close microphone do that.
Assistants that listen all the time (Siri, Alexa, Google) learn your voice once and then check
that the wake word and what follows are in that voice.

whisp takes the voice from the request itself, so it works before it has learnt anything, on the
Mac, with nothing sent anywhere.

## In an office

**What starts it.** Only its name, the key, or the app's button.

- **The name.** The small speech model that listens all day is told to expect "Hey Wisp", so it also
  writes that for "Hey Vishesh", "Hi Vishwas" or "Hey, wish me luck". It says how sure it is of each word,
  and of those it is seldom sure. When it isn't, the bigger model that reads your requests hears the same
  second or two without being told what to expect, and it starts only if that one writes the name too
  (`check` in `src/agent/wake.rs`). That takes it about half a second longer; what you say meanwhile is
  kept. All of it stays on the Mac.
- **The key.** Right ⌘ is also half of every shortcut you press with it. So nothing sounds or shows until
  it has been down by itself for a quarter of a second, or was tapped. Another key pressed with it, or a
  click within the first second, takes the whole thing back, and pressed while ⇧, ⌥ or ⌃ is down it is
  part of a shortcut from the start. What you say from the moment you press it is still heard.

**Whose words count.** The request belongs to whoever said the name or pressed the key. You need
not teach it anything first.

- The name itself is the first sample of your voice. After a key press there is none yet: you sit
  closest, so it starts from loudness and learns your voice from your first words. It keeps
  learning from what it is sure was you, for up to six seconds of speech, so a request gets clearer
  as it goes on (`src/agent/floor.rs`).
- What the microphone heard in the twelve seconds before is the room: the voices in it are other
  people. After a key press whisp only has that when the wake word is on and listens on the
  microphone you talk into.
- Every tenth of a second it weighs the whole recording again, by four signs: how loud the sound is
  next to you, whether the voice is more like yours than like anyone else's in the room, where the
  sound rises and falls (people start and stop at once), and the words. No sign decides alone, and
  an early mistake is put right later. Only the stretches it takes for yours are read; the rest is
  cut out before Whisper sees it.

**When it decides you have finished.** Not by silence: in an office there is none.

- It reads your words at each pause, and they set the wait: about half a second after a whole
  command ("open Chrome"), about a second after a sentence, 2.2 seconds when you stop on "and",
  "um", "saying", "को" or "कि" (`src/agent/turn.rs`).
- The hard limit: 2.2 seconds after the last word it was sure was yours, it sends, however many
  people go on talking. (Longer only if somebody who may be you begins right then, by 0.8 seconds at
  most, or if you set `pause_seconds` above 1.7.) A colleague as loud as you is the exception: whisp can
  take their words for yours and listen for as long as they talk. Tap the key or press **Send**.

**It begins before that.** What it has read at a pause goes to the model at once, see "It begins while
you still speak" below.

**When it is unsure, it sends.** It acts on what it took for yours rather than wait for the room to
go quiet. If it heard nothing of you for eight seconds it gives up; after a key press it says
"No speech heard". When somebody's sentence only sounded like its name, it stops after eight to ten
seconds, even if they talk on: by then it has read them twice without finding the name.

How a recording started decides the rest:

| Started by | What counts |
| --- | --- |
| The key, held | Everything said while it is down. Letting go sends all of it, whatever it sounds like (a cold, a whisper). Held while whisp already listens, it adds all you say from then on. |
| The key tapped, or the app's button | You asked, so the request is yours. A pause, another tap or **Send** ends it, and only your words are used. |
| The name | The same. Words before the name are not part of it. Once whisp is sure of your voiceprint, a name said in a clearly different voice is ignored. |
| A follow-up, or talking over it | It belongs to whoever asked the request before, and is compared with their voice. Words in a voice whisp can't tell, that Whisper itself is unsure of, are dropped as noise. |
| A yes or no | The whole answer must be a yes. While others talk it takes the action's own word ("send it"). In a voice whisp can't tell it must come with nothing else around it ("Yes, send it. I'll put the comments there" is two colleagues) and be said twice, and a "no" twice too while others talk. Without the voice model, where it can't tell any voice, a yes needs it once. A voice that is clearly someone else's answers nothing. Unclear is never a yes. |

## It begins while you still speak

A person you ask for something begins to look for it before you have finished. whisp does the same
(`src/agent/early.rs`): once it has read enough of a request, at a pause or after a few seconds of
talk, your model gets those words and begins.

**What it may do before you have finished** is look: read a window, find a file, read a document,
take a screenshot, run a command that surely only shows something (`ls`, `git log`; the list is in
`src/agent/policy.rs`).

**What waits until you have finished** is everything you would notice: opening, clicking, typing,
sending, AppleScript, any other command, a question to you, and every word it says or shows. Then:

- You said no more than it knew: what waited goes ahead at once.
- You said more, or something else: what waited is not done. The model gets all your words, keeps
  what it found and thinks again.
- You threw it away (Esc, the small ×, "stop"): nothing was done.

It begins only on what is surely a request, with nothing else at hand: after the key or the name, not
in a call, and not on a reply to an answer or a correction. "Open Chrome" and "next tab" need no model
and are done by rule as before. A mail or a file that is read for a request you then throw away has
been sent to your model all the same. If you don't want that, or pay by the word, set
`early_start = false`.

Timed with `src/agent/early_eval.rs` on an M3 Air with Claude Code (haiku): five made-up requests,
three times each, the words handed in at the pace of speech. The first words of the answer came 3.0
seconds after the last word instead of 5.4 (median). It gains most where you say what to look at first
and what to do with it after ("read the notes from Monday's meeting and write …": 2.9 instead of 7.4),
and little where the looking is quick and the work comes after it ("find the invoice and copy it": 4.4
instead of 5.9). In "delete the old report, no wait, move it" the model tried to delete it each time,
and each time that was held and never done.

## What you can say while it works or speaks, and what colleagues can't do

| You want to | Do this | In a voice whisp can't tell |
| --- | --- | --- |
| Stop it | "Stop", "cancel that", "ruk jao", "band karo", Esc, or Stop on the card. "Carry on" picks it up again for ten minutes. | The same words stop it. A new user must be able to. |
| Stop it with everyday words | "Leave it", "enough", "ruko", "bas", "rehne do" | A pause of three seconds, and the card says "Say it again to stop, or press Esc". The same words again within six seconds count. |
| Hold it | "Wait", "ek minute": it holds still for ten seconds and listens for the rest, thirty at most if somebody talks on. | A pause of three seconds. |
| Correct it | "No, the other file", "wait, on Thursday": the task hears it with its next step. | Said over its voice, the task hears it with the note that it may not be for it, three times a task at most. Said while it works in silence, nothing. |
| Add something | The name or the key, then the request. It waits its turn ("Next: …"); three can wait. Without the name the card says "For me? Then say "Hey Wisp" first". | Not without the name or the key. |
| Replace the task | "Stop and open Slack" | Never. |
| Hush its voice | "Be quiet", or just start talking | "Be quiet" works too: the voice is off for this task, the work goes on. Other talk hushes it for two seconds at most, then it goes on from the same place. |

A voice that is clearly someone else's does none of this. A colleague can still stop your task in
three ways, and "carry on" brings it back after each:

- A lone "Stop." from the next desk. So short a word says too little about whose voice it is.
- A plain "stop" said twice within six seconds, in any voice. The voice check may be wrong about you
  (a cold, a new microphone), and you must be able to stop it.
- "Hey Wisp, stop". The name works for anyone until whisp is sure of your voiceprint.

The name gets you in while it works, while it talks and in a call. "Hey wisp" is also found in the
middle of other people's talk, not only after a pause (`src/agent/called.rs`); the bare name only at
the start of a sentence.

Hindi and Hinglish: stop words count in both scripts and as the English model spells them ("ruku",
"rook jao", "buskaro"). They are still read less reliably than "stop": see Measured.

## Talking over whisp

While whisp talks it listens on the Mac's own microphone, takes its own voice out of what it hears
(WebRTC's echo canceller, `src/agent/ears.rs`), and asks whose voice is left. It compares it with
the voice that asked for what it is doing: the name you called it by, and what it was sure was
yours in your request (`src/agent/owner.rs`). You need not teach it anything for this. A voiceprint is
used as well when "Only my voice" is on.

| The voice over whisp's | What whisp does |
| --- | --- |
| Yours | Falls silent, mostly within half a second, is sure after one to one and a half, and listens. |
| Can't tell | Falls silent if the voice is as loud as you were, or somewhat like yours, for two seconds at most. Meanwhile it reads the words: "stop", a correction or its name get in. After anything else it goes on where it was. |
| Someone else's | Talks on. If it fell silent for them at first, it goes on after a second or so. |
| Any, when it knows nobody's (or the voice model is missing) | Falls silent, two seconds at most, and goes by the words. |

After it fell silent for nothing it talks on over the next voices for eight seconds. Your own voice,
and words meant for it, still get in.

The key and the name get in at once. The rest of the answer is kept, not dropped: if nothing comes
of it (a slipped key, a name nobody said) whisp goes on from the same place.

What the words may do is a rule of its own (`src/agent/meant.rs`), the table above. In the seconds after
an answer the same rule holds: your voice gets in with anything, one whisp can't tell only with a
correction ("no, I meant tomorrow") or, when whisp had asked something, a short answer. The model hears
that it may not have been meant for it, and says nothing when it wasn't.

The speaker and the microphone open afresh for each answer, a different few hundredths of a second
apart, so it first finds where its own voice is in the microphone.

Measured in a simulated room (an echoing speaker that distorts a little) with twelve people reading
aloud (VCTK), none of whom the limits were chosen on. One of them asks for something. Then a
colleague talks for 8 seconds over whisp's voice, 3, 8 or 13 dB quieter, or the one who asked says a
few words.

| | On the Mac's speakers | On headphones |
| --- | --- | --- |
| The colleague is listened to | 0, 0, 0 of 12 | 1, 1, 0 of 12 |
| It falls silent for them | 1.0, 0.5, 0.2 times, for about a second | 1.0, 0.8, 0.8 times, for under a second |
| Your 1.2 s of words get in | 19 of 24 | 23 of 24 |
| Your 0.6 s of words get in | 9 of 24 | 13 of 24 |

Their words were taken as ordinary talk here, and yours as "stop". Before this, without a voiceprint,
all of these colleagues but one were listened to. A colleague close by who says "stop it" can still
get in: with synthetic voices, a third of whose lines were like that, 8 of 56 did. Very short words of
yours still get lost: on speakers the canceller takes them away with the echo. The key always works.

The first try on a MacBook Air's own speakers and microphone: talking over it worked, but it paused
for nothing five times in two minutes, before it looked for its own voice at each answer. Not tried
there since.

## While it works in silence

While a task runs, "stop", "ruk jao" or "no, the other file" count without the name
(`src/agent/overhear.rs`), on the wake word's microphone, which is open anyway. Level and pitch
find somebody speaking near the Mac, the voice model says after 0.8 s, or at the end of a shorter
word, whether it is the one who asked, and only then are the words read, once, half a second after
they end. Talk of more than four seconds is a conversation, not a word to whisp. A voice it can't tell
may stop the work, but not change it.

In office noise, with the same twelve people: 35 of 36 sentences of 1.2 s from the one who asked were
read, and 20 of 36 of 0.6 s. Colleagues who talk without a pause cost 4.0, 0.8 and 0 readings a minute
(3, 8 and 13 dB quieter), and a look by the voice model about every second and a half.

It is off while whisp talks (the ears above do it then), while it records or waits for a yes or no,
during a call, when nobody's voice is known, and with the wake word switched off.

## What still helps

- **`whisp agent voice`.** Thirty seconds of reading aloud, and whisp knows your voice from the
  first word of every request, also after a key press, and ignores its name in another voice. In the
  test it made few requests better (51 % good instead of 49 %).
- **A headset.** Its microphone is nearer your mouth, so colleagues arrive quieter. The name is
  heard on the Mac's own microphone (`wake_mic`), and so is the request after it: with a headset,
  use the key.
- **The key instead of the name in a loud room.** The name was missed in more than a third of the
  loud test rooms. The key always opens the microphone.
- **Holding the key.** Everything while it is down is yours, and letting go sends it. Nothing has
  to be guessed. This is the way for a whisper, or right after someone louder than you.
- **The name and the request in one go.** "Hey Wisp, open Slack", without a pause after the name.
- **"Others are talking. Tap right ⌘ to send."** The pill shows this when, for most of the last
  three seconds, it heard speech that it does not take for yours. It may then miss your pause: tap
  the key or press **Send** when you are done.

## Teach it your voice

    whisp agent voice

It shows a few lines to read for 30 seconds and listens on every microphone you use (the
default one, such as AirPods, and the Mac's own). It keeps a voiceprint per microphone: a list
of numbers, never sound. `whisp agent status` shows whether it has one. Settings can forget it.

Without this, whisp learns your voice by itself, from dictations and from each request to the
agent, while "Only my voice" is on. Each recording counts once, and the voice most of them share,
on more than one occasion, is taken for yours: someone who borrows your Mac for a minute is
outvoted. It is "likely" yours first, which only helps to say "that's you", and "sure" later, which
is what lets whisp ignore the name in another voice. Reading aloud makes it sure at once.

A learnt voiceprint never decides a request alone: if it is unlike the voice that just said the
name, it is left out for that request.

## What the pill and the card tell you

- **While it listens**, the pill shows your words as they are read at each pause. Once you have
  spoken, its level bars lie flat while only other people talk. When others talk a lot it adds one
  line: "Others are talking. Tap right ⌘ to send." After twenty seconds it says how to send in any case. A tap on the key or **Send** sends at once; the
  small × forgets it and leaves the running work alone. While you hold the key, letting go sends.
- **After an answer** it listens for a few seconds. Hold the key in that time and only what you say
  from the press on counts, not what the room said before.
- **When it heard nothing** after you asked it to listen, it says so.
- **While it works**, the card shows the request as it was heard, each step, and "Next: …" for what
  waits. Only when it went quiet for a voice that wasn't yours does it add "Heard someone else,
  carrying on".
- **A yes or no** can be said, pressed on the card, or said with the key held. Said after its name, it
  must be all you say: "wisp, please open Slack" is the next request, not a yes. If the room is too
  loud to hear you, the question stays on the card for up to ten minutes. Silence is never a yes.
- **After a stop**, the card offers **Carry on** for ten seconds. It then takes the request up where it
  was, and asks again for anything that needs a yes.

## Settings

In `~/.config/whisp/config.toml`; most are in the app's Settings too:

| Setting | Default | What it does |
| --- | --- | --- |
| `[agent] pause_seconds` | 1.4 | The wait after words that say nothing either way, and the longest wait after a finished request. Between 0.5 and 3. |
| `[agent] flexible_pause` | true | Let the words set the wait. `false`: always wait `pause_seconds`. |
| `[agent] early_start` | true | Begin on a request while you are still saying it. `false`: only once you have finished. |
| `[agent] follow_up_seconds` | 6.0 | How long it listens for a reply after an answer. 0 turns that off. |
| `[agent] wake_word` | true | Listen for the name. |
| `[agent] wake_words` | "wisp", "whisp", "hey wisp" | What the name sounds like. |
| `[agent] wake_mic` | "built-in" | The microphone that listens for the name. |
| `[dictation] only_my_voice` | true | Learn your voiceprint and use it for the agent too. Off: only the voice of whoever asks counts, and nothing is learnt. |

There is no setting for the 2.2 second limit, and none that turns the voice check of a request off.

## Measured

**In a simulated office, with computer-made and public test voices. Not in real use.** 140 requests
the limits were not chosen on: quiet, office and loud rooms, English, Hindi and whispers, with
colleagues talking before, during and after. "Good" means: acted on within 2.5 seconds of the last
word, no word cut, under half a second of colleagues' speech in it.

| Of the requests | whisp 2.7.0 | Now, when it first sends | After you went on |
| --- | --- | --- | --- |
| Good | 22 % | 53 % | 55 % |
| A word cut | 16 % | 21 % | 14 % |
| Sent before the user had finished | 10 % | 16 % | |
| Half a second or more of colleagues in it | 57 % | 27 % | 28 % |
| Later than 2.5 seconds | 28 % | 6 % | |
| Never | 15 % | 1 % | |

The last column is after the first request was put right because you went on (see below). The gain is
that it acts, with less of other people's talk in it. Two or three points either way mean nothing here: one
request more or less, measured under six conditions.

Good requests by kind, 2.7.0 and now, when it first sends: quiet rooms 72 and 100 %, office 14 and
43 %, loud 5 and 33 %, whispers 17 and 53 %, Hindi 39 and 74 %. Without the voice model it is 47 % of
all, and 21 % come later than 2.5 seconds.

It does worst with laughter, a strong echo, two conversations at once, and somebody who talks over the
name: 5 to 8 of 28 such requests came out good. No rule we tried could tell those apart.

A separate test had whisp's real speech model read the result: 48 office and loud requests, with the
first version of the rule (45 % good by the measure above). 58 % came out understood, free of
colleagues' words and in time, against 29 % for 2.7.0. A request held 0.3 words of colleagues, against
5.6. Even when handed exactly the user's words, Whisper did not understand 23 % of the requests,
mostly with a colleague as loud as the user.

The name, 90 calls: 69 heard (66 before it was looked for in running talk). Quiet rooms 11 of 11,
office 23 of 28, loud 16 of 26, whispered 8 of 12, Hindi rooms 11 of 13. No false call in an hour
of other people's talk, which only shows fewer than about three an hour.

Starting by itself, with computer-made voices, many of them Indian: 1,308 sentences full of words that
sound like the name ("Hey Vishesh", "Hi, is this the finance team?", "Okay, which slide?"). 2.9 started
for 143 of them, now 19 do, and most of those are nearly the name ("Hey Wes", "Hey, waste paper", "Okay,
whisk it"). 2,000 everyday sounds, 2,400 single words and over an hour of ordinary talk did not start it.

The price is a few calls that were heard before. Of 372 in a quiet room 309 are heard, against 330: "Hey
Wisp" 161 of 186 (168 before), the name alone 49 of 66 (58 before). "Hey Wisp" is the surest way to call it.
Of 180 calls in simulated offices, in other voices, 139 are heard, against 140. The limits were chosen on
part of these recordings, so expect a little less in real life.

Short words, six voices: "Stop." was read 6 of 6 times alone and 5 of 6 over a colleague two metres
away. ruko, ruk jao, bas karo and "ek minute ruko" came out as a stop or a wait 14 of 16 times alone and
15 of 32 over a colleague, when whisp knows your voice and works in silence. Over a colleague "haan, bhej do" is mostly
lost: say it again, or press the button. "Stop" and Esc are the sure ways.

What words may do is pinned by tests: none of 253 everyday office sentences, in a voice whisp can't
tell, stops, replaces or confirms anything by itself. One in ten makes it pause for three seconds.

## What it can't do yet

- **A colleague as loud as you.** Someone leaning over your desk, or talking over the name or right
  after your last word, can end up in your request, delay it past 2.5 seconds, or keep it from
  starting. Whisper also mishears you most then. The voice check needs half a second or more of a
  voice to tell two people apart.
- **Whispering in a noisy room.** About half of the whispered requests came out good. While it works or
  talks, a whispered "stop" is not heard without the name or the key. Hold the key.
- **Long pauses in the middle of a request.** After 2.2 seconds, or sooner after words that sound
  finished ("find the invoice from last week … and forward it"), the first half is sent. If you go on
  within 2.5 seconds it is put right (below); later than that it isn't.
- **A pause after the name.** After a second of silence the name is read by itself. About one time in
  ten the bigger model doesn't recognise it. There is no chime then, but whisp goes on listening for
  eight seconds: say your request. If Whisper leaves the name out of that too, clear words still
  count, unless they start like the sentences it mistakes for the name ("Hey, what's up?").
- **The seconds after an answer.** They run on while a colleague talks, and your own short reply can be
  taken for a colleague's: 36 of 48 were heard in the test. Use the name, which counts there in any
  voice, or the key.
- **No voice model on the Mac** (`whisp models pull` fetches it). It then goes by loudness and words
  alone: more of colleagues' speech gets in, "stop" without the name is not heard while it works in
  silence, and a yes needs the action's own word. Anyone's "yes, send it" then counts. After an answer
  only a correction, or a reply to whisp's own question, counts without the name or the key.
- **Soft last words** are the ones that get cut.
- **Real rooms.** None of this has run in one. Real whispers, real headsets and a real open-plan
  floor are not measured.

## If it mishears

    whisp logs --bundle

makes a zip on the Desktop with the last three days of logs and your settings. The log has a line
per request, such as `agent heard (2.4 s of it, Them, 640 ms): [5 words]`, and `agent: read at a
pause: "[4 words]"` for each reading: how it went, not what was said, so it can go into a bug
report. To see the words yourself, set `[logs] words = true` and restart whisp. It then also keeps
the last ten requests as audio, exactly as the microphone heard them, colleagues included, and
`--recordings` adds those to the zip: listen to them before you send it. `whisp agent wake-test` listens for 25 seconds and prints, for each
call, when it finished and how much of the sound it took for yours.

## If you go on after a pause

When whisp sent your request at a pause and you go on speaking ("… and forward it to Asha"), it
holds its next step and its voice for a moment (`src/agent/after.rs`, `src/agent/goes_on.rs`). If the
voice model says it is still you, it waits until you have finished and takes the whole request in place
of the half. What the half has already opened stays open and isn't done twice. For a voice it can't tell
it waits 1.5 seconds at most, and leaves the words out.

The microphone stays open for 2.5 seconds after a request for this. The key, the name, Esc, a
dictation, a call, a question on the card and whisp's own voice end it at once. With `confirm = "never"`,
where nothing asks before a step, the first step waits until those seconds are over. It is off without the voice
model, and when you tap the key with a Bluetooth headset as the microphone.

What you say to a colleague in those seconds counts as going on, too. The model is told to ignore what
is plainly for somebody else.

In the simulated office, on requests it was not tuned on, 9 of 21 people who went on got their whole
request through, and cut requests fell from 26 % to 19 %. No colleague's words were joined to a
request.

## If this falls short

The next step is a small model trained for exactly this: given your voiceprint and the sound,
mark your speech frame by frame, including whispered speech and people talking over you
("personal voice activity detection"). It needs a few hundred hours of public speech mixed by
script, some of it turned to whisper, and a few minutes of you whispering to check against.
