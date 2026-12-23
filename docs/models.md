# Models

How to add a server or a model, and how thinking levels and request options work.

sai uses the Chat Completions API, so any server with an OpenAI-compatible endpoint works.

## Add a server

```toml
[providers.local]
base_url = "http://localhost:8000/v1"
```

The name after `providers.` is your choice.
`base_url` ends where `/chat/completions` begins, usually with `/v1`.
Without a list of models, sai asks the server which ones it has.
Choose one with `/model` or **ctrl+l**.

| Option | Meaning |
| --- | --- |
| `base_url` | Address of the server. |
| `api_key_env` | Environment variable that holds the key. |
| `api_key` | The key itself, or `"${NAME}"`. |
| `headers` | More HTTP headers, such as `{ "X-Title" = "sai" }`. |
| `models` | The models to offer. Left out, they come from the server. |

## Describe a model

Describe a model to set its context window, thinking levels, image support or request options.
When you describe one model of a provider, sai offers only the described ones.

```toml
[[providers.local.models]]
id = "Qwen/Qwen3.6-27B"
context_window = 131072
images = true
thinking = ["off", "high"]
extra_body = { chat_template_kwargs = { enable_thinking = "$thinking", preserve_thinking = true }, temperature = 0.6 }
```

| Option | Meaning |
| --- | --- |
| `id` | Name of the model on the server. The only required option. |
| `context_window` | Size in tokens. Compaction depends on it. |
| `max_tokens` | Limit for one response. Left out, the server decides. |
| `images` | Whether the model accepts images. `false` by default. |
| `thinking` | Supported levels, as a list or as a map from level to the value the server expects. |
| `reasoning` | `auto` sends past reasoning back in the field it arrived in. `always` adds an empty field where a message has none. `never` leaves it out. |
| `extra_body` | Added to every request. |

When neither the config nor the server says how large the context window is, sai assumes 128000 tokens.
Set `context_window` when it is smaller.

## Thinking levels

The levels are `off`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max`.
List the ones that the model supports.
**shift+tab** switches between them and `/thinking` shows them.

The level is sent as `reasoning_effort`, unless `extra_body` has a placeholder:

- `$effort` becomes the value of the current level.
- `$thinking` becomes `false` for `off` and `true` for all others.

```toml
# gpt-oss on vLLM
thinking = ["low", "medium", "high"]

# DeepSeek. The map sends another value than the name of the level.
thinking = { off = "disabled", high = "enabled" }
extra_body = { thinking = { type = "$effort" } }
reasoning = "always"
```

DeepSeek rejects past messages without reasoning while it thinks, so it needs `reasoning = "always"`.
Use `reasoning = "never"` for a server that rejects the reasoning field.

## Servers

- **vLLM** must parse tool calls and reasoning itself. Start it with `--enable-auto-tool-choice`, `--tool-call-parser` and `--reasoning-parser`.
- **SGLang** needs `--tool-call-parser` and `--reasoning-parser`.
- **llama.cpp** needs `--jinja` for tool calls. `-c` sets the context window.
- **Ollama** uses a small context window by default. Start it with a larger `OLLAMA_CONTEXT_LENGTH` and set the same number as `context_window`. Its address is `http://localhost:11434/v1`.
- **LM Studio** has the address `http://localhost:1234/v1`.

sai repeats the previous request and adds to its end, so the server can reuse what it has already processed.

## Which model is used

The first of these that is available: `-m`, the last model of a continued session, the last choice with `/model`, `model` in the config, the first model of the list.
`-m` takes `provider/model`, or only the ID when one provider has it.
