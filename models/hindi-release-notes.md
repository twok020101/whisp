The model whisp uses for the Hindi in a meeting. whisp downloads it by itself, the first time a
meeting has Hindi in it. It is not a version of whisp: for that, see the
[latest release](https://github.com/twok020101/whisp/releases/latest).

It is [TheWhisper large-v3-turbo](https://huggingface.co/TheStageAI/thewhisper-large-v3-turbo) by
TheStage AI ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), as
[converted for whisper.cpp by cstr](https://huggingface.co/cstr/thewhisper-large-v3-turbo-GGML).
The only change is its size: [`models/average.py`](https://github.com/twok020101/whisp/blob/main/models/average.py)
stores its weights as q5_0, a third of the original.

The file is shared under CC BY 4.0. Why whisp uses it for Hindi, and what was measured:
[docs/speech-model.md](https://github.com/twok020101/whisp/blob/main/docs/speech-model.md).
