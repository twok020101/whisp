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

Words written wrong, on a MacBook Air (M3, 16 GB), each with the window described below:

| | Whisper large-v3-turbo | whisp's model |
|---|---|---|
| Indian English, 256 recordings | 4.1% | 2.9% |
| English in accents from around the world, 240 recordings | 19.0% | 13.7% |
| Hindi (all with the full window) | 34.1% | 16.2% |
| Names from a names list, 49 spoken by computer voices | 42 right | 44 right |

It is not better at everything. With a names list, an everyday word that is also a name on it gets
a capital more often ("The Cursor is stuck"): in 6 of 40 sentences made to provoke that, against 1
before.

## Short dictations

Whisper always listens to 30 seconds, however short the clip, and that is most of the wait. This
model also works when it listens to less, so whisp gives it just enough:

| Length of the dictation | Window | Work, median |
|---|---|---|
| up to 8 seconds | 10 seconds | 0.4 s (1.3 before) |
| up to 14 seconds | 15 seconds | 0.6 s (1.3 before) |
| up to 19 seconds | 20 seconds | 0.8 s (1.4 before) |
| longer | 30 seconds | as before |

The limits were chosen on the recordings above. The final pass over a meeting always gets the full
30 seconds.

Two things had to change for this. whisper.cpp cut off the table that tells the model where in the
audio it is; it has to be squeezed to the shorter window instead, or the model repeats itself. whisp
changes that while it is built ([`patches/whisper.cmake`](../patches/whisper.cmake)). And the model
writes its time marks as if the window were still 30 seconds, so whisper.cpp could take the end of
a sentence for the end of the clip and drop the next one. Short windows run without time marks.

## Using another model

Settings → Models → Speech model, or `[models] whisper` in the config. A Mac that used the default
model moves to this one by itself: the old one stays in use until the new one is there, and is then
deleted. If you choose another model, whisp leaves it alone. With `[update] auto = "off"` nothing
changes until you pick it in Settings.

## Making it yourself

[`models/average.py`](../models/average.py) makes the file from the two originals and needs only
numpy. The [Speech model workflow](../.github/workflows/speech-model.yml) names the exact files,
checks them and the result, and publishes it, so you can see that the download is what this page
says. The file is shared under CC BY 4.0, like TheWhisper.
