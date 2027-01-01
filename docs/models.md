# Models

How to add, change and remove a model and choose effort levels and request options.

sai works with every server that has an OpenAI-compatible Chat Completions endpoint, Claude Code and Codex.

## Add a model

`/provider openai-chat-completions` opens a form and saves what you enter at the end of `config.toml`.
sai continues with the new model.

| Field | Meaning |
| --- | --- |
| Address | Address of the server, such as `localhost:8000`. |
| API key | The key itself, or `${NAME}` for an environment variable. Left empty, the one in `config.toml` for the same server is used. |
| Model ID | sai asks the server for its models when you come to this field. |
| Name | What sai shows instead of the ID. |
| Effort | The levels that the model supports. |
| Template kwargs | `chat_template_kwargs` as JSON, such as `{"enable_thinking": "$thinking"}` to turn reasoning off and on with the effort. |
| Context window | In tokens. Left empty, it is what the server says. |
| Images | Whether the model can read images. |
| Input price, output price, cached input price, cache write price | In dollars per million tokens, 0 by default. With them, sai shows what a session costs. |

The level `off` is sent as `none`, unless the template kwargs have `$thinking`.
Then a key with `$effort` is left out for `off`.

## Change or remove a model

`/provider` lists the models that `config.toml` describes for a server.
**enter** opens the form of one, and **x** removes it.
`/provider local/qwen3` opens the form of this model directly.

- The address and the API key belong to the provider, so a change counts for all its models.
- An empty API key field removes the key from `config.toml`.
- A new model ID changes the full name of the model.
  The agents that use it and what you have chosen in sai follow, but not `model` in `config.toml`.
- The last model of a provider takes the provider with it, with its address and key.
- **x** on Claude Code or Codex removes its entry, and **enter** adds it again.
- When an agent used a removed model, sai continues with another one, see "Which model is used" below.
  `model` in `config.toml` stays, so change it when it names the removed model, or choose another one with `/model`.
- When the classifier of auto mode was removed, the model of the session takes its place.

Changing and removing has to wait until no agent works.
The rest of `config.toml` stays as it is, but the comments inside a removed entry go with it.
Some changes, such as removing one model from a list in brackets, have to be made in the file, and sai says so.

## Add a server to config.toml

```toml
[providers.local]
base_url = "http://localhost:8000/v1"
```

The name after `providers.` is your choice.
`base_url` ends where `/chat/completions` begins, usually with `/v1`.
Without a list of models, sai asks the server which ones it has, at start and whenever `/model` opens.
Such a model has no effort levels and no images until you describe it.
After a change, run `/reload` and choose a model with `/model` or **ctrl+l**.

| Option | Meaning |
| --- | --- |
| `base_url` | Address of the server. |
| `api_key_env` | Name of the environment variable that holds the key. It is sent as `Authorization: Bearer`. |
| `api_key` | The key itself, or `"${NAME}"`. Used instead of `api_key_env` when both are set. |
| `headers` | More HTTP headers, such as `{ "X-Title" = "sai" }`. |
| `models` | The models to offer. Left out, they come from the server. |

Leave out both key options for a server without a key.

## Describe a model

Describe a model to set its context window, effort levels, image support or request options.
When you describe one model of a provider, sai offers only the described ones, so describe all that you use.

```toml
[[providers.local.models]]
id = "Qwen/Qwen3.6-27B"
context_window = 131072
images = true
effort = ["off", "high"]
extra_body = { chat_template_kwargs = { enable_thinking = "$thinking", preserve_thinking = true }, temperature = 0.6 }
```

| Option | Meaning |
| --- | --- |
| `id` | Name of the model, exactly as `<base_url>/models` lists it. The only required option. A provider can have each ID once, so put a second variant of a model under another provider. |
| `name` | What sai shows instead of the ID. |
| `context_window` | Size in tokens. Compaction depends on it. |
| `max_tokens` | Limit for one response. Left out, the server decides. |
| `images` | Whether the model accepts images. `false` by default. |
| `effort` | Supported levels, as a list or as a map from level to the value the server expects. |
| `reasoning` | `auto` sends past reasoning back in the field it arrived in. `always` adds an empty field where a message has none. `never` leaves it out. |
| `extra_body` | Added to every request. A field that sai sends too is replaced. |
| `price` | Dollars per million tokens, such as `{ input = 0.28, output = 0.42, cached_input = 0.028, cache_write = 0 }`. What is left out costs nothing. |

When neither the config nor the server says how large the context window is, sai assumes 128000 tokens, and `/model` shows it as `assumed`.
Set `context_window` to the real size then.

## Codex

Install the [Codex CLI](https://developers.openai.com/codex/cli/) and sign in with `codex login`.
Run `/provider codex` in sai and choose a model.
The command adds these lines to `config.toml`.

```toml
[providers.codex]
type = "codex"
```

sai runs `codex app-server` with the login of Codex.
Use a version that supports isolated dynamic tools and raw response events, such as 0.180.0.
Tools, permissions, skills and MCP servers are those of sai.
sai saves the conversation in its session and starts a fresh Codex thread for each turn.

Leave out `base_url`, `api_key`, `api_key_env` and `headers`.
To list only some models, set `models` with their IDs, effort levels and image support.
You can also set `name`, `context_window` and `price`.
When Codex reports plan limits, the status line shows the percentages used and `/usage` also shows when they reset.

## Claude Code

`/provider claude-code` adds the models of [Claude Code](https://code.claude.com/docs), which has to be installed and signed in.
It adds these lines to `config.toml`:

```toml
[providers.claude-code]
type = "claude-code"
```

sai runs `claude` only to talk to the model.
Tools, permissions, skills and MCP servers are those of sai.
The settings and hooks of Claude Code do not apply.
If a safeguard flags a request, Claude Code may answer once on a fallback model.
sai shows a warning with both models and the category when Claude Code reports one.
The next request goes back to the chosen model.

Requests count against the limits of your plan.
They use the account that is signed in, also when `ANTHROPIC_API_KEY` is set.
The cost that sai shows is what Claude Code reports, which is the price of the API and not of a plan.
Claude Code keeps these conversations too, in `~/.claude/projects`.

Models can be described here as well, but only `id`, `name`, `context_window`, `images` and the levels of `effort` count.
Claude Code has no level `minimal`.

## Effort

The effort says how much the model thinks before it answers.
Its levels are `off`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max`.
List the ones that the model supports.
**shift+tab** switches between them and `/effort` shows them.

sai starts with the level last chosen for the model, then `effort` at the top of `config.toml`, then `medium`.
When the model does not have it, the nearest level is used, and the higher of two that are equally near.

The level is sent as `reasoning_effort`, unless `extra_body` has this field or a placeholder:

- `$effort` becomes the value of the current level.
- `$thinking` becomes `false` for `off` and `true` for all others.

In a list, `off` has no value, so nothing is sent for it and the server uses its default.
Use a map or `$thinking` when the server has to be told.

```toml
# gpt-oss on vLLM
effort = ["low", "medium", "high"]

# A server that stops thinking with reasoning_effort = "none", such as vLLM, llama.cpp and Ollama.
effort = { off = "none", low = "low", high = "high" }

# DeepSeek. The map sends another value than the name of the level.
effort = { off = "disabled", high = "enabled" }
extra_body = { thinking = { type = "$effort" } }
reasoning = "always"
```

DeepSeek rejects a conversation with tool calls when past messages have no reasoning, so it needs `reasoning = "always"`.
Use `reasoning = "never"` for a server that rejects the reasoning field.

## Servers

- **vLLM** must parse tool calls and reasoning itself.
  Start it with `--enable-auto-tool-choice`, `--tool-call-parser` and `--reasoning-parser`.
  The names of the parsers depend on the model and are in its documentation.
- **SGLang** needs `--tool-call-parser` and `--reasoning-parser`, also with names that depend on the model.
- **llama.cpp** has the address `http://localhost:9931/v1`, or port 8080 in older versions, which also need `--jinja` for tool calls.
  `-c` sets the context window.
- **Ollama** has the address `http://localhost:11434/v1`.
  With less than 24 GiB of video memory its context window is only about 4000 tokens, which is too small for sai.
  Start it with a larger `OLLAMA_CONTEXT_LENGTH`, describe the model and set the same number as `context_window`.
- **LM Studio** has the address `http://localhost:1234/v1`.

## Find a problem

`curl <base_url>/models` shows whether the server runs, the IDs of its models and, on some servers, their context window.

- Tool calls or thoughts appear as text in the answer: the server does not parse them, see its entry above.
- **shift+tab** changes nothing or the model gets no image: describe the model with `effort` or `images`.
- The server refuses an image, for example a damaged one: sai sends the request again without the images that are new, and the model gets a note.
- The model forgets the task or its answers are cut: `context_window` is larger than the window of the server, or `max_tokens` is too small.
- `The environment variable NAME is not set.`: export it in the shell that starts sai, or add it with `/env` and start sai again.
- The server is slow to read a long prompt: sai waits up to 30 minutes for the first word of an answer.
- A server cannot be reached behind a proxy: sai uses the proxy in `http_proxy`, `https_proxy` or `all_proxy`, which can be a SOCKS proxy.
  `no_proxy` names the servers that are asked directly.
  Those on the same computer always are.

## Which model is used

The first of these that is available: `-m`, the last model of a continued session, the last choice with `/model`, `model` in the config, the first model of the list.
`-m` takes `provider/model`, or only the ID or the name when one model has it.
It counts for one run and does not change the last choice.
When the wanted model is missing, sai says which one it uses instead, and `sai -p -m` stops with an error.
A session whose model was missing returns to it when you continue it later, unless you have chosen another one.
