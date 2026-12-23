# Configuration

Where sai keeps its files, how `config.toml` works, and how to check a change.

## Files

| Path | Content |
| --- | --- |
| `~/.sai/config.toml` | Your config. sai never changes it by itself. |
| `~/.sai/AGENTS.md` | Your instructions for every project, see [skills.md](skills.md). |
| `~/.sai/skills` | Your skills, see [skills.md](skills.md). |
| `~/.sai/state.json` | Choices made in the interface: model, thinking levels, permissions, classifier. |
| `~/.sai/history.jsonl` | What you typed, for **↑**. Delete it to forget. |
| `~/.sai/sessions` | One folder for each session, see [sessions.md](sessions.md). |
| `~/.sai/logs` | Standard error of MCP servers, one `mcp-<name>.log` each. |
| `~/.sai/docs` | These files. sai writes them again when they differ from its version, so do not change them. |

Set `SAI_HOME` to use another folder than `~/.sai`.

There is no config file for one project.
A project has its own `AGENTS.md` and skills instead.

## config.toml

sai starts without this file, but it needs at least one provider to do anything.
`config.example.toml` next to this file shows every option with a comment.
An unknown option or a wrong value is an error, and sai does not start until it is corrected.

| Key | Meaning |
| --- | --- |
| `model` | Model to use until you choose one with `/model`. Written as `provider/model`. |
| `thinking` | Thinking level to start with: `off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. |
| `skills` | More folders with skills. Relative paths start at the working directory. |
| `[compaction]` | When and how a long conversation is summarized, see [sessions.md](sessions.md). |
| `[providers.<name>]` | A server with models, see [models.md](models.md). |
| `[mcp.<name>]` | An MCP server, see [mcp.md](mcp.md). |

TOML needs the plain keys, such as `model`, before the first `[table]`.

`${NAME}` in keys, headers and MCP settings is replaced by the environment variable.
Keep secrets in environment variables and not in this file.

## What takes effect when

- sai reads `config.toml` when it starts. After a change, quit and run `sai -c` to continue the same session.
- Choices made in the interface apply at once and to sessions that you start later. Other open windows keep theirs.
- A model or a thinking level chosen in the interface is used instead of the one in `config.toml`. Use `/model` and `/thinking` to change them.

## Check a change

A second sai reads the new config and shows whether it works:

```bash
sai -p "Say hello." < /dev/null                   # the config, the servers and the model
sai -m local/new-model -p "Say hello." < /dev/null # a new model
```

Problems go to standard error, such as a wrong option or an MCP server that did not start.
