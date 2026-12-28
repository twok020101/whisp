# whisp's speech model

whisp turns speech into text on your Mac with a Whisper model of its own,
`ggml-large-v3-turbo-whisp-q5_0.bin` (574 MB). It is the average of two public models, weight by
weight:

- **[Whisper large-v3-turbo](https://huggingface.co/openai/whisper-large-v3-turbo)** by OpenAI
  (MIT), which whisp used until 2.6.
- **[TheWhisper large-v3-turbo](https://huggingface.co/TheStageAI/thewhisper-large-v3-turbo)** by
  TheStage AI ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)): the same model, trained
  further, also on short pieces of audio.

TheWhisper alone hears accents better still, but it writes down every "um" and puts names from
your dictionary where nobody said them. The average keeps most of the gain and little of that.

## What it changes

Words written wrong, on a MacBook Air (M3, 16 GB), whisp's model with the windows described below:

| | Whisper large-v3-turbo | whisp's model |
|---|---|---|
| Indian English, 256 recordings | 4.1% | 2.9% |
| English in accents from around the world, 240 recordings | 19.0% | 13.7% |
| Hindi, 100 recordings | 34.1% | 17.0% |
| Hindi with the language on automatic, 60 of them | 40.5% (8 written as English) | 15.3% (none) |
| Names from a names list, 49 spoken by computer voices | 42 right | 44 right |

It is not better at everything. With a names list, an everyday word that is also a name on it gets
a capital more often ("Family is the Bedrock of a good life"): in 2 of 40 sentences made to provoke
that, against 1 before. English after a stretch of Hindi was once written in Hindi letters, in 1 of
60 recordings that took turns.

## Short dictations

Whisper always listens to 30 seconds, however short the clip, and that is most of the wait. This
model also works when it listens to less, so whisp gives it just enough:

| Length of the dictation | Window | Work, median |
|---|---|---|
| up to 8 seconds | 10 seconds | 0.4 s (1.3 before) |
| up to 14 seconds | 15 seconds | 0.6 s (1.3 before) |
| up to 19 seconds | 20 seconds | 0.8 s (1.4 before) |
| longer | 30 seconds | as before |

The limits were chosen on the recordings above. The final pass over a meeting gets the full
30 seconds, except on a computer without a graphics card (below).

Two things had to change for this. whisper.cpp cut off the table that tells the model where in the
audio it is; it has to be squeezed to the shorter window instead, or the model repeats itself. whisp
changes that while it is built ([`patches/whisper.cmake`](../patches/whisper.cmake)). And the model
writes its time marks as if the window were still 30 seconds, so whisper.cpp could take the end of
a sentence for the end of the clip and drop the next one. Short windows run without time marks.

### Without a graphics card

On Linux and Windows a processor may have to do all the work, and there every window costs many
times more: about 6 seconds for the 10 second window and 28 for the full one, on four slow cores.
So a meeting, or a file, is read there in pieces of up to 8 seconds, each in the short window; its
time marks are put right for the window's length; and what was heard to tell the language is used for the
words too, instead of listening twice. A 10 second clip then takes 8.5 seconds instead of 51. A
piece takes as long however short it is, so in a meeting what would only begin another one waits
until there is more. Those four cores then need about 15 seconds for every 13 of talk without a pause.
The price is a mistake now and then where a sentence is cut, since the model hears less around it.

## Meetings in two languages

In an Indian meeting people switch between English, Hindi and Hinglish, often from one sentence to
the next. Reading a 15 second chunk in one language wrote the other one in the wrong letters, or as
words nobody said. So a meeting is read phrase by phrase: every 2 to 5 seconds of speech is asked
for its language (the short windows above make that cheap), and each stretch in one language is
read by itself, with the full 30 seconds and time marks. A chunk now ends in a pause, so no word
is cut in two. English comes out in English letters and Hindi in Devanagari.

The Hindi stretches are read by a second model, `ggml-large-v3-turbo-thewhisper-q5_0.bin`:
TheWhisper as it is, only made smaller. The average above is there for the sake of English names,
and it costs Hindi. The English stretches, and everything outside meetings, stay with whisp's own
model. The second model is about 570 MB. whisp downloads it by itself once your meetings had half
a minute of Hindi in them, so a Mac that never hears Hindi never gets it; it is loaded only while
a meeting has Hindi in it and takes about 550 MB of memory for that time; and it is used beside
whisp's own model only. `[models] hindi = ""` or Settings → Models → Hindi in meetings
keeps to one model, and `whisp models pull --hindi` downloads it at once.

Words written wrong, counting a word as right in either script when it sounds the same:

| | Whisper large-v3-turbo (2.6) | 2.7.0 | phrase by phrase | and Hindi by the second model |
|---|---|---|---|---|
| Six real conversations in Hindi and Hinglish, 15 minutes | 54.9% | 18.7% | 16.3% | 11.5% |
| of those, the two far from the microphone | 68.1% | 18.0% | 11.9% | 8.1% |
| A made-up meeting that mixes all three: 6 computer voices, with and without office talk | 39.8% | 5.8% | 2.1% | 3.0% |
| the same, when English in Hindi letters counts as wrong | 41.4% | 28.2% | 5.5% | 6.3% |

Most of the first step is Hindi that was taken for English and translated. Far from the microphone
whisp also left out soft words when someone talked without a pause, because it took the softest
talk for the sound of the room. The made-up meeting is 756 words, so the last two columns differ
there by 7 words: a number written as a digit, a word split in two, and two short English
sentences over office talk that were taken for Hindi, which the second model writes in Hindi
letters. TheWhisper alone, told that everything is Hindi, gets 12.4% of the real conversations
wrong, but writes every English sentence of the made-up meeting in Hindi letters.

The recordings are from [indic-diarbench](https://huggingface.co/datasets/sarvamai/indic-diarbench)
(CC BY 4.0). All of it was measured on a Linux computer with whisp's own code, except the 2.6
column, which is that model read 15 seconds at a time by a test script.

On a MacBook Air (M3, 16 GB) with the second model, whisp reads these conversations 3.1 times
faster than they are spoken and takes 1.4 GB of memory at the peak: 4.0 times and 0.8 GB with one
model, 3.7 times and 0.8 GB with 2.7.0. The more often a meeting changes language, the more work
it is.

## Silence

Whisper writes "Thank you." over silence, and is as sure of it as when someone says it. So whisp
believes a lone "Thank you" or "Bye" only when the voice detector that meetings use hears someone
speak. A lone word Whisper is unsure of ("Okay." over a fan) is checked the same way.

## Using another model

Settings → Models → Speech model, or `[models] whisper` in the config. A Mac that used the default
model moves to this one by itself: the old one stays in use until the new one is there, and is then
deleted. If you choose another model, whisp leaves it alone. With `[update] auto = "off"` nothing
changes until you pick it in Settings.

## Making it yourself

[`models/average.py`](../models/average.py) makes the file from the two originals and needs only
numpy. The [Speech model workflow](../.github/workflows/speech-model.yml) names the exact files,
checks them and the result, and publishes it, so you can see that the download is what this page
says. The same script and workflow make the model for Hindi (`average.py STOCK TUNED 1 OUT`: all
of TheWhisper, stored as q5_0). Both files are shared under CC BY 4.0, like TheWhisper.
