# Choosing the model

Speech is always transcribed on your Mac by [whisp's own Whisper model](speech-model.md). This page is about the *text* model, which
tidies dictation and writes meeting notes. `[llm] provider` in `~/.config/whisp/config.toml`
(or Settings → Models in Whisp.app) picks it:

| `provider` | Who does the work | What you need |
|---|---|---|
| `"auto"` (default) | Bedrock if this Mac has the AWS profile, otherwise Claude Code | one of the two below |
| `"bedrock"` | Amazon Bedrock in your own AWS account | an AWS profile |
| `"claude-code"` | the Claude Code installed and signed in on this Mac | Claude Code |
| `"openai"` | any server that speaks OpenAI's chat completions | its address, and a key if it wants one |
| `"none"` | nobody: raw dictation, transcript-only meetings | nothing |

`"auto"` never picks `"openai"`: your text goes to a new address only when you type that address.
The voice agent is separate (`[agent] brain`) and works with Bedrock or Claude Code only.

After a change, `whisp test-llm` sends one word to each model, and `whisp models text` lists what
the server has.

## On this Mac, offline

With [Ollama](https://ollama.com) or [LM Studio](https://lmstudio.ai), nothing leaves the Mac at
all: speech, cleanup and notes are all local.

```toml
[llm]
provider = "openai"
base_url = "http://localhost:11434/v1"   # Ollama. LM Studio: http://localhost:1234/v1
cleanup_model = "gemma3:4b"              # small and fast; any model you have pulled
notes_model = "qwen3:14b"                # larger, for the notes after a call
cleanup_timeout_seconds = 8              # a local model can be slower than a hosted one
```

Two things to know:

- **Long meetings need a longer context.** On a Mac with less than 24 GB of graphics memory,
  Ollama reads only about 4,000 tokens by default and silently drops the rest, which is a short
  call. Raise it with the slider in the Ollama app's settings, or
  `OLLAMA_CONTEXT_LENGTH=32000 ollama serve`.
- **The first dictation after a pause is slower** while the model loads. whisp asks for the model
  as soon as you start to speak, and pastes the raw text if the cleanup is not back in time.

## Your company's gateway

LiteLLM, vLLM and most in-house gateways speak the same protocol.

```toml
[llm]
provider = "openai"
base_url = "https://llm.example.com/v1"
api_key_env = "LLM_GATEWAY_KEY"          # the variable's name, never the key
cleanup_model = "fast"
notes_model = "smart"
```

## Azure OpenAI

Use the `v1` address, and your deployment names as models.

```toml
[llm]
provider = "openai"
base_url = "https://YOUR-RESOURCE.openai.azure.com/openai/v1"
api_key_env = "AZURE_OPENAI_API_KEY"
cleanup_model = "your-small-deployment"
notes_model = "your-large-deployment"
```

Without a key, sign in with Entra instead:
`api_key_command = "az account get-access-token --resource https://ai.azure.com --query accessToken -o tsv"`.

## Google Vertex

Vertex wants a short-lived token, which `gcloud` prints. whisp keeps it for 30 minutes and gets a
new one when it runs out.

```toml
[llm]
provider = "openai"
base_url = "https://us-central1-aiplatform.googleapis.com/v1/projects/YOUR-PROJECT/locations/us-central1/endpoints/openapi"
api_key_command = "gcloud auth print-access-token"
cleanup_model = "google/YOUR-FAST-MODEL"
notes_model = "google/YOUR-LARGER-MODEL"
```

## OpenAI, OpenRouter and others

```toml
[llm]
provider = "openai"
base_url = "https://api.openai.com/v1"   # OpenRouter: https://openrouter.ai/api/v1
api_key_env = "OPENAI_API_KEY"
```

## Where the key lives

Never in whisp's config. Give it the *name* of an environment variable (`api_key_env`; whisp also
looks in your login shell, so Whisp.app finds it), or a command that prints it
(`api_key_command`). To keep it in the macOS Keychain:

```sh
security add-generic-password -a "$USER" -s whisp-llm -w      # asks for the key
```

```toml
api_key_command = "security find-generic-password -s whisp-llm -w"
```

whisp refuses to send a key over plain `http://` except to this Mac, does not follow redirects,
and keeps the key out of its logs.
