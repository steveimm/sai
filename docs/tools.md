# Tools

What the model can do, with its limits: files, search, commands, web, subagents and background tasks.

| Tool | Action |
| --- | --- |
| `read` | Reads a text file, an image or the entries of a folder. Up to 2000 lines or 50 KB at once. |
| `grep` | Searches file contents with the engine of ripgrep, which is part of sai. |
| `find` | Finds files by name. |
| `bash` | Runs a command and waits for it. |
| `edit`, `write` | Change a part of a file, or create or replace a whole one. |
| `web_search`, `web_fetch` | Search the web and read a page. |
| `subagent` | Gives a task to a subagent. |
| `bg_process`, `bg_watch` | Run a command in the background, or repeat a check. |

MCP servers add more, see [mcp.md](mcp.md).
Independent calls of one response run at the same time.
`edit`, `write` and MCP tools that are not marked as read-only by their server run alone and in order.
There is no option to turn a built-in tool off.

## Search

`grep` and `find` skip `.git` and files that `.gitignore` ignores.
Each stops after 30 seconds and returns what it has found.

## Commands

Every command runs in a new `bash` in the working directory, without terminal input.
A program that needs a password or a menu fails instead of waiting.
There is no time limit unless the model sets one.
**esc** stops a command, and **alt+b** moves it to the background, so that the agent can go on.
The model sees the last 2000 lines or 50 KB of the output.
The whole output, up to 50 MB, is in the folder of the session.

## Background tasks

The model can start a command in the background, such as a server or a long build, and is told when it ends.
It can also watch a condition: until a check succeeds, whenever its output changes, or as a reminder at an interval.
`/bg` shows all tasks and their output, and **x** stops one.
Background tasks end with sai.
In `sai -p` there are none.

## Subagents

The model gives a self-contained task to a subagent, such as a broad search or a review.
A subagent has its own context, the same model and the same tools except subagents and background tasks.
Its answer arrives by itself, and you can keep talking to the main agent.
Up to 4 run at once and others wait.
`/agents` or **↓** and **enter** shows what one does. **x** stops it.
To use one, say so in your message, for example "Let a subagent review the diff".

## Web

`web_search` uses the hosted MCP service of [Exa](https://exa.ai/docs), which works without a key up to its free limit.
Set the environment variable `EXA_API_KEY` to use your account.
`web_fetch` loads public pages directly and turns them into Markdown.
It does not run JavaScript, and it does not open addresses of the own computer or the local network.
