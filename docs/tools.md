# Tools

What the model can do, with its limits: files, search, commands, web, subagents and background tasks.

| Tool | Action |
| --- | --- |
| `read` | Reads a text file, an image or the entries of a folder. Up to 2000 lines, 50 KB or 500 entries at once. Images need a model with `images = true`, see [models.md](models.md). |
| `grep` | Searches file contents with ripgrep. |
| `find` | Finds files by name. |
| `bash` | Runs a command and waits for it. |
| `edit`, `write` | Change a part of a file, or create or replace a whole one. |
| `web_search`, `web_fetch` | Search the web and read a page. |
| `tool_search` | Finds and loads tools of MCP servers, see [mcp.md](mcp.md). |
| `subagent` | Gives a task to a subagent, and pauses, resumes or stops it. |
| `bg_process`, `bg_watch` | Run a command in the background, or repeat a check. |

MCP servers add more, see [mcp.md](mcp.md).
When one response has several calls, reads, searches, web pages, commands and MCP tools that their server marks as read-only run at the same time.
All other calls run alone and in order.

The side chat of `/btw` can only use `read`, `grep`, `find`, `web_search`, `web_fetch`,
and MCP tools that their server marks as read-only.
The main agent has to load such a tool first, unless its server has `"exposure": "direct"`.

## Search

`grep` and `find` skip `.git` and files that `.gitignore` or `.ignore` names.
They name what they could not read, and a folder that they left out because its rules are far too large.
Other hidden files are searched.
`grep` returns 100 matches unless the model asks for more, and `find` returns up to 1000 files.
Each stops after 30 seconds and returns what it has found.

## Commands

Every command runs in a new `bash` in the working directory, without terminal input.
It has the environment that sai was started with and the variables of `[env]`, see [configuration.md](configuration.md).
sai also sets `TERM`, `PAGER`, `GIT_PAGER`, `GIT_EDITOR` and `GIT_TERMINAL_PROMPT`, so that no pager, editor or password prompt opens.
It does not read `~/.bashrc`, so aliases do not work.
A program that needs a password or a menu fails instead of waiting.
There is no time limit unless the model sets one.
**esc** stops a command, and **alt+b** with an empty input moves it to the background, so that the agent can go on.
What a command leaves running with `&` is stopped when it ends.
The model sees the last 2000 lines or 50 KB of the output.
When that is not all, the output is saved in the folder of the session, up to 50 MB.

## Background tasks

The model can start a command in the background, such as a server or a long build, and is told when it ends.
It can also watch a condition: until a check succeeds or 30 minutes have passed, whenever its output changes, or as a reminder at an interval of at least a minute.
`/bg` lists running processes and watchers first, then finished, failed or stopped processes.
Press **enter** to see the output or **x** to stop a running task.
Background tasks end with sai, and when you change to another session.
In `sai -p` there are none.

## Subagents

The model gives a self-contained task to a subagent, such as a broad search or a review.
A subagent has its own context and the same tools except subagents and background tasks.
It works in the folder of the main agent, or in one that the main agent names, such as a git worktree, with the `AGENTS.md` files and skills of that folder.
Naming a folder needs approval in the modes manual and auto, see [permissions.md](permissions.md).
When that folder no longer exists, the subagent goes on in the folder of the main agent, and both are told.
The MCP servers are always those of the main agent.
It does not get the notes of the main agent, see [memory.md](memory.md).
It uses the model and effort of the main agent unless you ask for others, such as "Let a subagent with low effort look for it".
Its answer arrives by itself, and you can keep talking to the main agent.
The main agent can also write to a subagent that runs, pause it, and resume one that is paused or has ended, with all it knows.
Pausing a subagent interrupts it, and the main agent gets no answer until it goes on.
Stopping one ends its work, and the main agent gets what it has so far.
In the view of a subagent, "From Main" stands above what the main agent has written.
`/agents` lists all of them, **enter** shows what one does and **x** stops it.
Those that run, wait or are paused are also listed below the input, where **↓** or a click selects them and **ctrl+x** stops one.
To use one, say so in your message, for example "Let a subagent review the diff".
For a large task with several of them, there is the skill `subagent-orchestrate`, see [skills.md](skills.md).

Up to 4 subagents run at once and others wait.
To change the number, press **+** or **-** in `/agents`, or set `max_subagents` in `config.toml`, see [configuration.md](configuration.md).
A lower number stops none that runs.

With a subagent on screen, you work with this one:

- What you type and `/skill:<name>` go to it, also when it is paused or has ended.
  Then it goes on, and its answer goes to the main agent again.
- `/model`, `/effort` and **shift+tab** change only this subagent, from its next request on.
- **ctrl+c** with an empty input pauses it, and the main agent is told.
  **esc** goes back to the main agent and stops nothing.
- Commands with `!` run for the main agent and in its folder, and all other slash commands are about the session.

Subagents stay with their session.
When you leave it, or when sai crashes, those that run or wait are paused.
None goes on by itself when you continue the session.
Write to one or ask the main agent to resume it, and it goes on with all it knows.

## Web

`web_search` uses the hosted MCP service of [Exa](https://exa.ai/docs), which works without a key up to its free limit.
Searches without a key start half a second apart.
One that Exa refuses because of its limit goes behind the others and is sent up to two more times, after pauses of 2 and 5 seconds.
When the limit of the day is used up, sai does not try again.
To use your account, which has higher limits, set the environment variable `EXA_API_KEY`, for example with `/env`, see [configuration.md](configuration.md).
Behind a proxy or over IPv6, Exa requires a key.
`web_fetch` loads public pages of up to 5 MB, without a proxy, and turns them into Markdown.
It does not run JavaScript.
It also does not read PDF files or open addresses of this computer or the local network.
For these, the model can use `curl` with `bash`.
