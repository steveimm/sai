# Configuration

Where sai keeps its files, how `config.toml` works, and how to check a change.

## Files

| Path | Content |
| --- | --- |
| `~/.sai/config.toml` | Your config. `/provider` adds, changes and removes models, and `/env` changes the variables in `[env]`. |
| `~/.sai/AGENTS.md` | Your instructions for every project, see [skills.md](skills.md). |
| `~/.sai/skills` | Your skills and those that come with sai, see [skills.md](skills.md). |
| `~/.sai/mcp.json` | Your MCP servers, see [mcp.md](mcp.md). |
| `~/.sai/memory` | The notes of the agent, one folder for each project, see [memory.md](memory.md). |
| `~/.sai/state.json` | Choices made in the interface: model, effort of each model, permissions, classifier, number of subagents that run at once, width of the panel, whether thinking is shown, whether memory is off, skills and MCP servers that you turned off or on, and the Python environments for `sai serve`. |
| `~/.sai/history.jsonl` | What you typed, for **↑**. Delete it to forget. |
| `~/.sai/sessions` | One folder for each session, see [sessions.md](sessions.md). |
| `~/.sai/changes` | Copies of the files in folders without a git repository, from which `sai serve` shows the changes, see [web.md](web.md). |
| `~/.sai/logs` | Standard error of MCP servers, one `mcp-<name>.log` each, and the logs of the language servers of `sai serve`. |
| `~/.sai/servers` | The language servers that you have installed in the browser, see [web.md](web.md). |
| `~/.sai/docs` | These files. sai writes them again when they differ from its version, so do not change them. |

Set `SAI_HOME` to use another folder than `~/.sai`.

A project can have its own `AGENTS.md`, skills and `mcp.json`, but no `config.toml`.

## config.toml

`config.example.toml` next to this file shows every option with a comment.
An unknown option or a wrong value is an error, and sai does not start until it is corrected.

| Key | Meaning |
| --- | --- |
| `model` | Model to use until you choose one with `/model`. Written as `provider/model`. |
| `effort` | How much the model thinks, until you choose a level with `/effort`: `off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. |
| `max_subagents` | How many subagents run at once, until you change the number in `/agents`: 1 or more, 4 by default. |
| `skills` | More folders with skills. Relative paths start at the working directory. |
| `[env]` | Environment variables for sai and everything that it starts, see below. |
| `[compaction]` | When and how a long conversation is summarized, see [sessions.md](sessions.md). |
| `[providers.<name>]` | A server with models, Claude Code or Codex, see [models.md](models.md). |

TOML needs the plain keys, such as `model`, before the first `[table]`.

### Environment variables

```toml
[env]
EXA_API_KEY = "..."
```

These variables are set for sai, the commands of the agent, MCP servers, Claude Code and Codex.
Claude Code gets none that start with `ANTHROPIC_`, except those for services such as Bedrock and Vertex.
Each value is a text in quotes, also a number.
One that is already set in the shell that starts sai keeps its value.
Restart sai to apply a change, because `/reload` is not enough.

`/env` shows, adds, changes and deletes these variables, also while the agent works.
The list has at most the last 4 characters of each value, and **enter** shows all of it in a form.
A variable without effect has a yellow `■` that says why: a restart is required, or it is overridden by the shell.
`/env` leaves the rest of `config.toml` as it is, but deletes the comment behind a variable together with it.
After a change, only you can read and write the file.
Change the file by hand for a value with line breaks or tabs, and to add or delete one in `env = { ... }`.

`${NAME}` in `api_key` and `headers` is replaced by the environment variable, also in `mcp.json`.
The variable comes from the shell or from `[env]`.

The agent can read `config.toml` and all environment variables.
Do not publish the file when it has keys, for example with your dotfiles.

## What takes effect when

- `/reload` applies changes of `config.toml`, `AGENTS.md`, skills, notes and `mcp.json` to the open session.
  The agent cannot run it, so it asks you to after it has changed one of these files.
  When `config.toml` has an error, sai shows it and reloads nothing.
  Only `[env]` needs a restart.
- Without `/reload`, `config.toml` is read when sai starts, and the other files also when you open a session or change the folder with `/cd`.
- An open session keeps its model and effort, also after `/reload` and `/new`.
  A changed `model` in `config.toml` counts when sai starts.
  A changed `effort` also counts after `/reload`, for a model that you switch to or that had no effort levels before.
- Choices made in the interface apply at once and to sessions that you start later.
  The agent cannot make them, so it asks you to.
  A change of `state.json` by hand has no effect on a sai that is running, also not with `/reload`.
- A model, an effort or a number of subagents chosen in the interface is used instead of the one in `config.toml`, also after a change of that file.
  Use `/model`, `/effort` and `/agents` to change them.

## Check a change

A second sai reads the new config and shows whether it works:

```bash
sai -p "Say hello." < /dev/null                    # the config, the MCP servers of this folder and the current model
sai -m local/new-model -p "Say hello." < /dev/null # a new provider or model
```

A command of the agent has the variables that `[env]` had when sai started.
To check a changed one, remove the old value first, such as with `env -u EXA_API_KEY sai -p "Say hello." < /dev/null`.

Problems go to standard error, such as a wrong option, a provider that does not list its models or an MCP server that did not start.
A provider with `models` in the config is asked only when you use one of them, so use `-m` after you add one.

The check is saved as a session of the folder.
When it is the latest one, `sai -c` continues the check, so use `sai --resume` to choose yours.
