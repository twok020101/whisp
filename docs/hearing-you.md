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
| The wake word, a follow-up, a cut-in, a yes or no | Only your voice or a whisper. Someone else alone is ignored. Whisper-only recordings are acted on only when the words are clear. |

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
(WebRTC's echo canceller, `src/agent/ears.rs`), and falls silent as soon as someone talks. Then it
finds out who: your voice, and it listens; anything else, and it goes on from where it stopped.
Before it has learnt your voice, anyone can stop it, except in the first five seconds on speakers and the
first second of each later answer.

The speaker and the microphone open afresh for each answer, a different few hundredths of a second
apart, so it first finds where its own voice is in the microphone. A scrap under a second that is
hardly like your voice counts only when it says stop, wait or whisp's name.

Measured in a simulated room (an echoing speaker that distorts a little), five public voices as
whisp, four as you, 16 pairs. "Goes quiet" is the median time after your first sound.

| whisp in the microphone | Goes quiet | Sure it is you | Missed | Stopped by itself |
| --- | --- | --- | --- | --- |
| Not at all (headphones) | 0.13 s | 0.6 s | 0 of 16 | never |
| About as loud as you | 0.16 s | 0.6 s | 0 of 16 | never |
| Louder than you (about 8 dB) | 0.19 s | 0.6 s | 0 of 16 | never |
| Far louder (about 18 dB) | 0.7 s | 0.7 s | 4 of 16 | never |

Over three answers in a row, up to 8 dB louder than you, it never stopped by itself.
Far louder, it did 6 times in 44 runs, and once took its own voice for yours.

The first try on a MacBook Air's own speakers and microphone: talking over it worked, but it paused
for nothing five times in two minutes, before it looked for its own voice at each answer. Not tried
there since.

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
