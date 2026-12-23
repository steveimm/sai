# Sessions

How conversations are saved and continued, how to go back and branch, and how compaction works.

## Continue a session

```bash
sai -c                 # the latest session of this folder
sai --resume           # choose one
sai --resume <id>      # a certain one from any folder, the ID is shown when you quit
```

The list has the sessions of this folder, and **tab** shows those of all folders.
`/resume` does the same inside sai, and `/new` starts a new session.
Every message is saved at once, so a session also continues after a crash.
Commands that ran in the background may still run then, and the model is told so.

A continued session keeps its folder, model and effort.
It can be open in only one window at a time.
Background tasks and subagents end when you leave a session, and `/new`, `/resume` and `/quit` ask first.

## Go back and branch

`/tree`, or **esc** twice with an empty input, shows the conversation with all its branches.
Lines show where it splits, and `●` marks the messages of the current branch.
Type to filter the messages, and choose one to continue from there:

- Your own message returns to the input, and the conversation continues before it. Change it and send it again.
- After anything else, such as an answer, the conversation continues with your next message.

What came later stays in the session as another branch, and `/tree` brings you back to it.
To return to its end, choose its last message.
The model only sees the current branch.

Files stay as they are, so use git to restore them.
When commands or tools ran after the chosen message, the model is told to read the files again.

## Change the folder

`/cd <folder>` continues the session in another folder, with the instructions, skills and MCP servers of that folder.
From then on, `sai -c` finds the session in the new folder.

## Compaction

When the context window is nearly full, sai asks the model for a summary of the older messages and continues with it.
The recent messages stay as they are, and the whole conversation stays on screen and in the file of the session.
`/usage` shows what fills the window, with the largest file of instructions, MCP server and message.
`/compact` summarizes at any time, and `/compact the API design` tells the model what matters most.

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
| `session.jsonl` | The conversation and the tokens of each request, one JSON object in each line. Compaction and going back add lines and remove none. |
| `meta.json` | ID, folder and title, which is the first message. The list of sessions reads it. |
| `<id>.jsonl` | The conversation of a subagent. |
| `side-<id>.jsonl` | The side chat of `/btw`. A continued session starts with an empty one. |
| `process-<n>.log`, `watch-<n>.log` | Output of a background task, or of a command that printed more than the model sees. |
| `result-<id>.txt` | A long result of an MCP tool. |

To delete a session, delete its folder while it is not open.
