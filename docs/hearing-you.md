# How the agent hears only you

Dictation starts when you hold a key, so whisp knows you are the one speaking. The agent also
listens on its own: for its name, for a follow-up after it answers, for a yes or no. In an
office those moments are full of other people. This page says how whisp tells your words from
theirs, how well that works on test voices, and what it does not do.

## What Wispr Flow and others do

Wispr Flow is push to talk with a cloud model trained on quiet and noisy speech. Its own guide
says a whisper works when the microphone is close, and to prefer a built-in or wired microphone
over Bluetooth. It does not separate speakers; the key press and a close microphone do that.
Assistants that listen all the time (Siri, Alexa, Google) learn your voice once and then check
that the wake word and what follows are in that voice.

whisp does both, on the Mac, with nothing sent anywhere.

## Teach it your voice once

    whisp agent voice

It shows a few lines to read for 30 seconds and listens on every microphone you use (the
default one, such as AirPods, and the Mac's own). It keeps a voiceprint per microphone: a list
of numbers, never sound. `whisp agent status` shows whether it has one. Settings can forget it.

Without this, whisp still learns your voice slowly from dictation and falls back to loudness.
Each dictation counts once, and the voice most of them share, on more than one occasion, is taken
for yours: someone who borrows your Mac for a minute is outvoted. A voice learnt by a whisp before
this rule is checked the same way against your next dictations, and dropped if it was somebody
else's.

## How each moment is sorted

Every second and a half of sound is judged two ways (`src/whose.rs`):

1. **Does it have a pitch?** Ordinary talk does; a whisper does not. A whisper also does not
   carry across a room, so whispered speech at the microphone is taken as yours.
2. **Is it like your voiceprint?** Speech with a pitch is compared with your voiceprint.
   Unlike is dropped.

Breaths and trailing words at the edge of someone else's sentence go with that person.

How strict whisp is depends on how the recording started:

| Started by | What counts |
| --- | --- |
| Your key or the app's button | You pressed it, so you spoke. Other voices are still cut out. If none of it is like your voiceprint (a cold, a new microphone), whisp hears by loudness as before and says so in the log. |
| The wake word, a follow-up, a cut-in | Only your voice or a whisper. Someone else alone is ignored. Whisper-only recordings are acted on only when the words are clear. |
| A yes or no | The same, and the whole answer must be a yes. While others talk, or without a voiceprint, it takes the action's own word ("send it"). Unclear is never a yes. |

Other changes for quiet speech: sound is brought up to a normal level before it is written
down, the end-of-speech detector for the agent accepts a whisper, the wake listener accepts a
quieter "hey wisp", and other people talking no longer hold a recording open.

## What the pill and the card tell you

- **While it listens**, the pill shows your words as they are read. When others are talking, a pause
  is hard to tell, so it adds one line: "Others are talking. Tap right ⌘ to send." A tap on the key
  or **Send** sends what you said; the small × forgets it and leaves the running work alone. While
  you hold the key, letting go sends.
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

## Measured

Seven sets of real voices (public test recordings), the real voiceprint model, the code in
this repository. Each person takes a turn as "you"; every other person is the colleague,
equally loud.

| Case | Result |
| --- | --- |
| Your words kept, colleague speaking before and after | 99 % |
| Colleague's words that slip through in that case | 3 % (worst voice pair 13 %) |
| Your whisper kept, with a colleague 25 times louder afterwards | 100 % |
| Colleague alone taken for you (clips of 1.5 to 6 s) | 7 of 173 |

The slips are between voices that sound alike (same sex, age and language).

## Talking over whisp

While whisp talks it listens on the Mac's own microphone, takes its own voice out of what it hears
(WebRTC's echo canceller, `src/agent/ears.rs`), and asks whose voice is left. It compares it with
the voice that asked for what it is doing: the name you called it by, and the first three seconds
of your request (`src/agent/owner.rs`). You need not teach it anything for this. A voiceprint is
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

What the words may do is a rule of its own (`src/agent/meant.rs`): "stop" always counts, "no, …" goes to
the running task with its next step, and the rest of an office's talk changes nothing. In the seconds after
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

While a task runs, "stop", "ruko" or "no, the other file" count without the name
(`src/agent/overhear.rs`), on the wake word's microphone, which is open anyway. Level and pitch
find somebody speaking near the Mac, the voice model says after 0.8 s, or at the end of a shorter
word, whether it is the one who asked, and only then are the words read, once, half a second after
they end. Talk of more than four seconds is a conversation, not a word to whisp. A voice it can't tell may
stop the work, but not change it.

In office noise, with the same twelve people: 35 of 36 sentences of 1.2 s from the one who asked were
read, and 20 of 36 of 0.6 s. Colleagues who talk without a pause cost 4.0, 0.8 and 0 readings a minute
(3, 8 and 13 dB quieter), and a look by the voice model about every second and a half.

It is off while whisp talks (the ears above do it then), while it records or waits for a yes or no,
during a call, when nobody's voice is known, and with the wake word switched off.

## Not measured yet

- Real whispers. The whisper in these tests is made from normal speech by removing its pitch.
- How well Whisper writes down a real whisper on your microphones.
- The levels of a whisper at AirPods and at the Mac's own microphone; the floors are estimates.

`whisp agent wake-test` prints how a recording of yours was sorted, and each request logs a
line such as `of 6.2 s, 1.8 s your voice, 0.0 s whispered or soft, 3.9 s other voices`.

## If this falls short

The next step is a small model trained for exactly this: given your voiceprint and the sound,
mark your speech frame by frame, including whispered speech and people talking over you
("personal voice activity detection"). It needs a few hundred hours of public speech mixed by
script, some of it turned to whisper, and a few minutes of you whispering to check against.
