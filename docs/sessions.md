# Sessions

How conversations are saved and continued, how to go back, and how compaction works.

## Continue a session

```bash
sai -c                 # the latest session of this folder
sai --resume           # choose one
sai --resume <id>      # a certain one, the ID is shown when you quit
```

`/resume` does the same inside sai, and `/new` starts a new session.
Every message is saved at once, so a session also continues after a crash.
A continued session keeps its model and thinking level.

## Go back

`/rewind`, or **esc** twice with an empty input, lists your earlier messages.
Choose one to continue before it, with its text in the input.
Files stay as they are, so use git to restore them.

## Change the folder

`/cd <folder>` continues the session in another folder, with the instructions and skills of that folder.

## Compaction

When the context window is nearly full, sai asks the model for a summary of the older messages and continues with it.
The recent messages stay as they are.
`/compact` does this at any time, and `/compact the API design` tells the model what matters most.

```toml
[compaction]
auto = true
reserve_tokens = 16384
keep_tokens = 20000
prompt = "Summarize the conversation. Keep file paths, decisions and open tasks."
```

| Option | Meaning |
| --- | --- |
| `auto` | `false` compacts only with `/compact` or when a request no longer fits. |
| `reserve_tokens` | Compact when fewer tokens than this are left. |
| `keep_tokens` | About this much of the recent conversation stays as it is. |
| `prompt` | Replaces the built-in instructions for the summary. |

Both numbers are at most a quarter of the context window.

## Files of a session

A session is a folder in `~/.sai/sessions` with these files:

| File | Content |
| --- | --- |
| `session.jsonl` | The conversation, one JSON object in each line. Compaction and going back add lines and remove none. |
| `meta.json` | What the list of sessions shows. |

The transcripts of subagents, the logs of commands and long results of MCP tools are in the same folder.
To delete a session, delete its folder while it is not open.
