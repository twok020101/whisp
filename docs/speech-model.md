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

Words written wrong, on a MacBook Air (M3, 16 GB):

| | Whisper large-v3-turbo | whisp's model |
|---|---|---|
| Indian English, 256 recordings | 4.1% | 3.1% |
| English in accents from around the world, 240 recordings | 19.0% | 13.5% |
| Hindi | 34.1% | 16.2% |
| Names from a names list, 49 spoken | 42 right | 45 right |

It is not better at everything: a word that sounds like a name in your dictionary is written as
that name more often. In 40 sentences made to provoke that, it happened in 10 (1 before). Without
a names list it never did.

## Short dictations

Whisper always listens to 30 seconds, however short the clip, and that is most of the wait. This
model also works when it listens to just 10 seconds, so whisp has it do that for dictations up to
10 seconds: about 0.4 seconds of work instead of 1.4. The rest, and the final pass over a meeting,
get the full 30 seconds.

whisper.cpp needs a small change for this, made while whisp is built
([`patches/whisper.cmake`](../patches/whisper.cmake)): the table that tells the model where in the
audio it is must be squeezed to the shorter window, not cut off. Cut off, the model repeats itself.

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
