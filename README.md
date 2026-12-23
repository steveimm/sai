# sai

A lean coding agent for the terminal.
It works with any OpenAI-compatible endpoint, such as vLLM, SGLang, llama.cpp, LM Studio or a hosted service.

- One binary, no runtime. The first frame is on screen in about 20 ms.
- Past reasoning is sent back in the field it arrived in, and requests only grow at the end, so prefix caches stay valid.
- Subagents, background tasks, side questions, MCP servers, web search, permissions and compaction are built in.
- One look and one set of defaults. There are no themes and no plugins.

## Install

Linux on x86_64 and arm64, and macOS on Apple Silicon:

```bash
curl -fsSL https://raw.githubusercontent.com/steveimm/sai/main/install.sh | bash
```

This needs no Rust.
It downloads the latest release, checks its checksum and puts `sai` into `~/.local/bin`.
For another folder or version, end the command with `| SAI_INSTALL_DIR=~/bin bash` or `| SAI_VERSION=0.1.0 bash`.
The Linux builds need glibc 2.34 or later, which Ubuntu 22.04, Debian 12 and RHEL 9 have.

To build it yourself with [Rust](https://rustup.rs) 1.91 or later and a C compiler:

```bash
cargo install --locked --git https://github.com/steveimm/sai
```

### Update

```bash
sai update
```

This downloads the latest release and replaces the running program.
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
[Models](docs/models.md) explains keys, context windows and what each server needs, such as a larger window for Ollama.
Then start sai in your project:

```bash
sai                        # new session
sai "fix the failing test" # new session with a prompt
sai -c                     # continue the latest session of this folder
sai --resume               # choose a session
sai -p "explain main.rs"   # print the answer and exit
```

By default, sai runs every tool call without asking.
`/permissions` changes that.

These keys are enough to start, and `/help` shows more:

| Key | Action |
| --- | --- |
| **enter** | Send. While the agent works, the message is queued. |
| **ctrl+j** | Add a line. |
| **esc** | Interrupt. Twice to go back to a message or another branch. |
| **ctrl+l**, **shift+tab** | Choose the model, change the effort. |
| **ctrl+c** twice | Quit. |

## Documentation

The guides are part of the program, and the agent reads them when you ask about sai.
For example, "add the GitHub MCP server", "which keys work in the input box" or "use my Ollama server".

| Guide | Content |
| --- | --- |
| [Configuration](docs/configuration.md) | Files, `config.toml`, and how to check a change. |
| [Models](docs/models.md) | Servers, context windows, effort levels and request options. |
| [MCP servers](docs/mcp.md) | Add servers for you or for one project, choose their tools and find problems. |
| [Project instructions and skills](docs/skills.md) | `AGENTS.md` and `SKILL.md`. |
| [Permissions](docs/permissions.md) | Which tool calls run without asking. |
| [Interface](docs/interface.md) | All keys and commands. |
| [Sessions](docs/sessions.md) | Continue, go back, branches and compaction. |
| [Tools](docs/tools.md) | What the model can do, with subagents and background tasks. |
| [Command line and scripts](docs/scripts.md) | All options and `sai -p`. |

[config.example.toml](docs/config.example.toml) shows every option, with examples for Qwen, gpt-oss and DeepSeek.

## Development

See [AGENTS.md](AGENTS.md) for the structure and the rules of this repository.

```bash
cargo run
cargo test
cargo clippy --all-targets
```

## License

[MIT](LICENSE)
