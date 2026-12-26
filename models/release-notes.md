The speech model whisp downloads by itself. It is not a version of whisp: for that, see the
[latest release](https://github.com/twok020101/whisp/releases/latest).

It is the average of two public models, made with
[`models/average.py`](https://github.com/twok020101/whisp/blob/main/models/average.py) and stored
as q5_0 for whisper.cpp:

- [Whisper large-v3-turbo](https://huggingface.co/openai/whisper-large-v3-turbo) by OpenAI (MIT), as
  [converted for whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp).
- [TheWhisper large-v3-turbo](https://huggingface.co/TheStageAI/thewhisper-large-v3-turbo) by TheStage AI
  ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), as
  [converted for whisper.cpp by cstr](https://huggingface.co/cstr/thewhisper-large-v3-turbo-GGML).

The file is shared under CC BY 4.0. How it was chosen and measured:
[docs/speech-model.md](https://github.com/twok020101/whisp/blob/main/docs/speech-model.md).
