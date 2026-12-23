# Configuration

Where sai keeps its files, how `config.toml` works, and how to check a change.

## Files

| Path | Content |
| --- | --- |
| `~/.sai/config.toml` | Your config. sai never changes it by itself. |
| `~/.sai/AGENTS.md` | Your instructions for every project, see [skills.md](skills.md). |
| `~/.sai/skills` | Your skills, see [skills.md](skills.md). |
| `~/.sai/mcp.json` | Your MCP servers, see [mcp.md](mcp.md). |
| `~/.sai/state.json` | Choices made in the interface: model, effort of each model, permissions, classifier, width of the panel. |
| `~/.sai/history.jsonl` | What you typed, for **↑**. Delete it to forget. |
| `~/.sai/sessions` | One folder for each session, see [sessions.md](sessions.md). |
| `~/.sai/logs` | Standard error of MCP servers, one `mcp-<name>.log` each. |
| `~/.sai/docs` | These files. sai writes them again when they differ from its version, so do not change them. |

Set `SAI_HOME` to use another folder than `~/.sai`.

There is no config file for one project.
A project has its own `AGENTS.md`, skills and `mcp.json` instead.

## config.toml

sai starts only when this file has at least one provider.
`config.example.toml` next to this file shows every option with a comment.
An unknown option or a wrong value is an error, and sai does not start until it is corrected.

| Key | Meaning |
| --- | --- |
| `model` | Model to use until you choose one with `/model`. Written as `provider/model`. |
| `effort` | How much the model thinks, until you choose a level with `/effort`: `off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. |
| `skills` | More folders with skills. Relative paths start at the working directory. |
| `[compaction]` | When and how a long conversation is summarized, see [sessions.md](sessions.md). |
| `[providers.<name>]` | A server with models, see [models.md](models.md). |

TOML needs the plain keys, such as `model`, before the first `[table]`.

`${NAME}` in `api_key` and `headers` is replaced by the environment variable, also in `mcp.json`.
Keep secrets in environment variables and not in this file.
The variable must be exported in the shell that starts sai.

## What takes effect when

- sai reads `config.toml` when it starts. After a change, quit and run `sai -c` to continue the same session.
- sai reads `mcp.json` when it opens a session, after `/cd` and whenever `/mcp` opens. No restart is needed.
- Choices made in the interface apply at once and to sessions that you start later. Other open windows keep theirs.
- A model or an effort chosen in the interface is used instead of the one in `config.toml`, also after a change of that file. Use `/model` and `/effort` to change them.

## Check a change

A second sai reads the new config and shows whether it works:

```bash
sai -p "Say hello." < /dev/null                    # the config, the MCP servers of this folder and the current model
sai -m local/new-model -p "Say hello." < /dev/null # a new provider or model
```

Problems go to standard error, such as a wrong option, a provider that does not list its models or an MCP server that did not start.
A provider with `models` in the config is asked only when you use one of them, so use `-m` after you add one.

The check is saved as a session of the folder.
When it is the latest one, `sai -c` continues the check, so use `sai --resume` to choose yours.
