# sai

A lean coding agent for the terminal.
It works with any OpenAI-compatible endpoint, such as vLLM, SGLang, llama.cpp, LM Studio or a hosted service.

- One binary, no runtime. The first frame is on screen in about 20 ms.
- Past reasoning is sent back in the field it arrived in, and requests only grow at the end, so prefix caches stay valid.
- Subagents, background tasks, MCP servers, web search, permissions and compaction are built in.
- One look and one set of defaults. There are no themes and no plugins.

## Install

Linux and macOS, x86_64 and arm64:

```bash
curl -fsSL https://raw.githubusercontent.com/steveimm/sai/main/install.sh | sh
```

This downloads the latest release, checks its checksum and puts `sai` into `~/.local/bin`.
Set `SAI_INSTALL_DIR` for another folder or `SAI_VERSION` for another version.
The Linux builds need glibc 2.35 or later, which Ubuntu 22.04 and Debian 12 have.

While the repository is private, use the GitHub CLI to get the script:

```bash
gh api repos/steveimm/sai/contents/install.sh -H "Accept: application/vnd.github.raw" | sh
```

To build it yourself with [Rust](https://rustup.rs) 1.91 or later and a C compiler:

```bash
cargo install --locked --git https://github.com/steveimm/sai
```

For a private repository, git needs access to it. Run `gh auth setup-git` once.

### Update

```bash
sai update
```

This installs the latest release over the running program.
If you build from source, run the `cargo install` command again.
[CHANGELOG.md](CHANGELOG.md) lists what changed.

### Uninstall

Delete the program. Delete `~/.sai` as well to remove the config and all sessions.

```bash
rm "$(command -v sai)"
```

## Set up

Create `~/.sai/config.toml` with at least one provider:

```toml
[providers.local]
base_url = "http://localhost:8000/v1"
```

sai asks the server which models it has.
Describe a model yourself to set its context window, thinking levels, image support and request options:

```toml
model = "local/Qwen/Qwen3.6-27B"

[[providers.local.models]]
id = "Qwen/Qwen3.6-27B"
context_window = 131072
images = true
thinking = ["off", "high"]
extra_body = { chat_template_kwargs = { enable_thinking = "$thinking", preserve_thinking = true }, temperature = 0.6 }
```

[config.example.toml](config.example.toml) shows every option, with examples for Qwen, gpt-oss and DeepSeek.

### Model options

| Option | Meaning |
| --- | --- |
| `id` | Name of the model on the server. |
| `context_window` | Size in tokens, 128000 by default. Compaction depends on it. |
| `max_tokens` | Limit for one response. Left out, the server decides. |
| `images` | Whether the model accepts images. |
| `thinking` | Supported levels, as a list or as a map from level to the value the server expects. |
| `reasoning` | `auto` sends past reasoning back. `always` adds an empty field where a message has none. `never` leaves it out. |
| `extra_body` | Added to every request. `$thinking` becomes `true` or `false`, `$effort` the value of the current level. |

Without a placeholder in `extra_body`, the level is sent as `reasoning_effort`.
Providers take `base_url`, `api_key` or `api_key_env`, and `headers`.

## Use

```bash
sai                        # new session
sai "fix the failing test" # new session with a prompt
sai -c                     # continue the latest session of this folder
sai --resume               # choose a session
sai -p "explain main.rs"   # print the answer and exit, also reads standard input
sai -p "/review main.rs"   # use a skill
sai -m local/other-model   # use another model
sai --permissions manual   # use another permission mode for this run
```

`sai -p` reads standard input to its end. In a script without input, add `< /dev/null`.

### Keys

| Key | Action |
| --- | --- |
| **enter** | Send. While the agent works, the message is queued. |
| **ctrl+j**, **alt+enter**, **shift+enter** | Add a line. A `\` before **enter** does the same. |
| **↑**, **↓** | Go through earlier prompts of this folder, starting from an empty input. |
| **ctrl+p**, **ctrl+n** | Same as **↑** and **↓** in the input and in lists. |
| **ctrl+w**, **ctrl+u**, **ctrl+k** | Delete a word or to the start or end of the line. **ctrl+y** inserts it again. |
| **ctrl+_** | Undo. |
| **esc** | Interrupt or close. Queued messages return to the input. |
| **esc** twice | Go back to an earlier message, when nothing runs and the input is empty. |
| **ctrl+c** | Clear the input or interrupt. Twice to quit. |
| **ctrl+d** | Quit when the input is empty. |
| **ctrl+z** | Suspend sai. `fg` brings it back. |
| **tab** | Switch queued messages between steering and follow-up. |
| **alt+s** | Interrupt and send the queued messages now. |
| **alt+↑** | Edit the queued messages. |
| **alt+b** | Move the running command to the background. |
| **↓** | Select a subagent or the background tasks below the input. |
| **shift+tab** | Change the thinking level. |
| **ctrl+l** | Choose the model. |
| **ctrl+o** | Show or hide the details of all tool calls and thoughts. A click on the first or last row of one does this for it alone. |
| **ctrl+g** | Edit the input in `$EDITOR`. |
| **ctrl+v** | Paste an image or text. |
| **pgup**, **pgdn**, wheel | Scroll. |
| **ctrl+home**, **ctrl+end** | Go to the start or the end of the conversation. |
| **ctrl+↑**, **ctrl+↓** | Go to the previous or next answer. On macOS **ctrl+option+↑** and **ctrl+option+↓**. |

Some terminals, such as GNOME Terminal and macOS Terminal, send the same code for **enter** and **shift+enter**.
Use **ctrl+j** there.
On macOS, **alt** is **option**.
It works as a key only when the terminal sends it as Meta, such as with "Use Option as Meta key" in Terminal.
Pasting with **ctrl+v** needs `wl-paste` or `xclip` on Linux.
On macOS, images need `pngpaste`.
Selected text is copied when the mouse button is released. A double click selects a word and a triple click a line.
Copying uses `wl-copy`, `xclip` or `xsel` on Linux.
Without one, sai asks the terminal, and not every terminal does it.
Hold **shift** while you drag to select with the terminal itself.
Steering messages reach the model after its current tool calls, follow-ups once it is done.

sai notifies you through the terminal when it needs an answer or is done and you are elsewhere.
In tmux, `set -g focus-events on` lets sai know whether you are looking.

Type `@` to complete a file.
**tab** opens a folder.
Type `!` to run a command yourself.
The model sees the command and its output with your next message.
Put a space first to send a message that starts with `/` or `!`.

### Commands

| Command | Action |
| --- | --- |
| `/model`, `/thinking` | Choose the model or the thinking level. |
| `/permissions` | Choose which tool calls need approval. |
| `/new`, `/resume` | Start or continue a session. `/clear` does the same as `/new`. |
| `/rewind` | Go back to an earlier message to change it. Files stay as they are. |
| `/cd <folder>` | Continue the session in another folder. |
| `/compact [focus]` | Summarize the conversation to free context. |
| `/agents`, `/bg` | View subagents or background tasks. **x** stops one. |
| `/pin` | Keep a message in view on the right. |
| `/copy` | Copy the last answer. |
| `/mcp` | Show MCP servers and their state. |
| `/help` | Show keys and commands. |
| `/quit` | Quit. Also `/exit`. |
| `/skills` | Show the skills and why one was not loaded. |
| `/<skill>` | Use a skill. |

## Permissions

| Mode | Behavior |
| --- | --- |
| **yolo** | Runs every tool call without asking. This is the default. |
| **manual** | Asks before every call that can change something or send data. |
| **auto** | Asks a classifier model first and you only when it flags a call or fails. |

Rejecting a call stops the run, so you can say what to do instead.
Text that you type while a question is open goes to the input box. After that, choose with **↑** or **↓** before you press **enter**.
The mode applies to subagents too and to sessions that you start later.
Other open windows keep theirs.
`--permissions <mode>` sets the mode for one run and does not save it.
`sai -p` cannot ask, so it refuses calls that need approval.

These modes are not a sandbox. An approved command can do anything that you can do.

## Project instructions and skills

sai reads `AGENTS.md`, or `CLAUDE.md` where there is none, from `~/.sai` and from every folder between the root and the working directory.
Skills are folders with a `SKILL.md`.
sai looks in `.sai/skills` and `.agents/skills` of the working directory and every folder above it, then in `~/.sai/skills` and `~/.agents/skills`, then in the folders of `skills` in the config.
When two have the same name, the first one is used.

```markdown
---
name: review
description: Reviews changed code. Use it before a commit.
---
Read the diff of the working tree and list bugs first, then style.
```

The model reads a skill when it needs it, and `/<skill>` uses one directly.
With `disable-model-invocation: true` only you can use it, so it works as a saved prompt.
A skill that you add while sai runs works with `/<skill>` at once.
The model learns of it in the next session.

## MCP servers

```toml
[mcp.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]

[mcp.github]
url = "https://api.githubcopilot.com/mcp/"
headers = { Authorization = "Bearer ${GITHUB_TOKEN}" }
tools = ["search_code", "get_file_contents"]
```

The tools of a server are named `mcp__<server>__<tool>`. Every definition takes context, so list the `tools` you need.
Standard error of a server goes to `~/.sai/logs`.

## Web access

`web_search` uses the hosted MCP service of [Exa](https://exa.ai/docs), which works without a key up to its free limit.
Set `EXA_API_KEY` to use your account.
`web_fetch` loads public pages directly and turns them into Markdown.

## Files

| Path | Content |
| --- | --- |
| `~/.sai/config.toml` | Your config. sai never changes it. |
| `~/.sai/state.json` | Choices made in the interface: model, thinking levels, permissions. |
| `~/.sai/history.jsonl` | What you typed, for **↑**. Delete it to forget. |
| `~/.sai/sessions` | One folder for each session, with its subagents and command logs. |
| `~/.sai/logs` | Output of MCP servers. |

Set `SAI_HOME` to use another folder than `~/.sai`.

## Development

See [AGENTS.md](AGENTS.md) for the structure and the rules of this repository.

```bash
cargo run
cargo test
cargo clippy --all-targets
```

## License

MIT. Parts are adapted from other projects, see [NOTICE](NOTICE).
