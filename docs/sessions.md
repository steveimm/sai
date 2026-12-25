# Sessions

How conversations are saved and continued, how to go back and branch, and how compaction works.

## Continue a session

```bash
sai -c                 # the latest session of this folder
sai --resume           # choose one
sai --resume <id>      # a certain one from any folder, the ID is shown when you quit
sai --resume <name>    # the one that you named so
```

The list has the sessions of this folder, and **tab** shows those of all folders.
`/resume` does the same inside sai, and `/new` starts a new session.

A continued session keeps its folder, model and effort.
It can be open in only one window at a time.
Background tasks end when you leave a session.
Subagents that run or wait are paused, and you can let them go on when you continue it, see [tools.md](tools.md).

`/rename login page` names the session, and a later `/rename` replaces the name.
Type in the list to find a session by its name or its first message.
On the command line, put a name with spaces in quotes, such as `sai --resume "login page"`.

## Go back and branch

`/tree`, or **esc** twice with an empty input, shows the conversation with all its branches.
Choose a message to continue from there:

- Your own message returns to the input, to change it and send it again.
- After an answer or a command that you ran with `!`, the conversation continues with your next message.

What came later stays in the session as another branch.
To return to it, choose its last message.
The model only sees the current branch.
Subagents and background tasks go on, and their results wait for your next message.

Files stay as they are, so use git to restore them.

## Change the folder

`/cd <folder>` continues the session in another folder, with the instructions, skills, notes and MCP servers of that folder.
From then on, `sai -c` finds the session in the new folder.

## Compaction

When the context window is nearly full, sai asks the model for a summary of the older messages and continues with it.
The recent messages stay as they are.
`/usage` shows what fills the window, with the largest file of instructions, MCP server and message.
`/compact` summarizes earlier, once the conversation is longer than `keep_tokens`, and `/compact the API design` tells the model what matters most.

These are the defaults in `config.toml`:

```toml
[compaction]
auto = true
reserve_tokens = 16384
keep_tokens = 20000
```

| Option | Meaning |
| --- | --- |
| `auto` | `false` compacts only with `/compact` or when a request no longer fits. |
| `reserve_tokens` | Compact when fewer tokens than this are left. At most a quarter of the context window. |
| `keep_tokens` | About this much of the recent conversation stays as it is. At most a quarter of the context window. |
| `prompt` | Replaces the built-in instructions for the summary, such as `"Summarize the conversation. Keep file paths and open tasks."` |

When compaction comes too early or too late, the size of the context window is probably wrong.
Set `context_window` of the model, see [models.md](models.md).

## Files of a session

A session is a folder in `~/.sai/sessions`, named after its start and its ID, with these files:

| File | Content |
| --- | --- |
| `session.jsonl` | The conversation and the tokens and cost of each request, one JSON object in each line. Compaction and going back add lines and remove none. |
| `meta.json` | ID, folder, name and title, which is the first message. The list of sessions reads it. |
| `<id>.jsonl` | The conversation of a subagent. |
| `side-<id>.jsonl` | The side chat of `/btw`. There is another file for each time that you clear it, and a continued session starts with an empty one. |
| `process-<n>.log`, `watch-<n>.log` | Output of a background task, or of a command that printed more than the model sees. |
| `result-<id>.txt` | A long result of an MCP tool. |

To delete a session, delete its folder while it is not open.
