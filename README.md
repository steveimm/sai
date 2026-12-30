# sai

A lean coding agent for the terminal and the browser.
It works with any OpenAI-compatible endpoint, Claude Code and Codex.
Subagents, background tasks, side questions, MCP servers, skills, memory, web search and permissions are built in.

## Install

On Linux, or macOS with Apple Silicon:

```bash
curl -fsSL https://raw.githubusercontent.com/steveimm/sai/main/install.sh | bash
```

Or build it with [Rust](https://rustup.rs):

```bash
cargo install --locked --git https://github.com/steveimm/sai
```

This leaves out the page for the browser.
To build it too, see [Web support](docs/web.md#build-it-yourself).

`sai update` installs the latest version.
To uninstall, delete `~/.local/bin/sai`, or run `cargo uninstall sai` if you built it.
`~/.sai` holds the config and all sessions, so delete it too.

## Set up

Start `sai` in your project and run `/provider` to add a model.
It asks for the address of the server, the API key and what the model supports, and saves them in `~/.sai/config.toml`.
For Claude Code or Codex, sign in with the program and run `/provider claude-code` or `/provider codex` in sai.
[Models](docs/models.md) has the settings of each server and how to write the file yourself.

```bash
sai                        # new session
sai "fix the failing test" # new session with a prompt
sai -c                     # continue the latest session of this folder
sai --resume               # choose a session
sai -p "explain main.rs"   # print the answer and exit
sai serve                  # show sai in the browser
```

Add [MCP servers](docs/mcp.md) and [skills](docs/skills.md) from the command line:

```bash
sai mcp install files npx -y @modelcontextprotocol/server-filesystem .
sai skill install anthropics/skills pdf
```

By default, sai runs every tool call without asking.
`/permissions` changes that, and `/help` shows the keys and commands.

## Documentation

- [Configuration](docs/configuration.md) and an [example with every option](docs/config.example.toml)
- [Models](docs/models.md)
- [Interface](docs/interface.md)
- [Web support](docs/web.md)
- [Sessions](docs/sessions.md)
- [Permissions](docs/permissions.md)
- [Tools](docs/tools.md)
- [MCP servers](docs/mcp.md)
- [Project instructions and skills](docs/skills.md)
- [Memory](docs/memory.md)
- [Command line and scripts](docs/scripts.md)

## Development

See [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE)
