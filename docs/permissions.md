# Permissions

Which tool calls run without asking, and how to change that.

| Mode | Behavior |
| --- | --- |
| **yolo** | Runs every tool call without asking. This is the default. |
| **manual** | Asks before every call that can change something or send data. |
| **auto** | Asks a classifier model first, and you only when it flags a call or fails. |

Change the mode with `/permissions`, or with `/permissions auto` directly.
The choice applies to subagents at once, and to sessions and `sai -p` that you start later.
It is saved as `permissions` in `~/.sai/state.json`.
sai reads that file only when it starts, so the agent asks you to use `/permissions` instead of changing it.
`sai --permissions manual` sets the mode for one run and does not save it.

There are no rules for single tools or commands, such as always allowing `git status`.
These modes are not a sandbox.
An approved command can do anything that you can do.

## Which calls need approval

- Never: `read`, `grep`, `find`, `tool_search`, `subagent` without `cwd`, reminders, and listing, reading or stopping background tasks.
  `read`, `grep` and `find` also work outside of the working directory.
  Each call of a subagent is checked on its own.
  So is each call of the side chat of `/btw`, which can only read in every mode, see [tools.md](tools.md).
- Not for the notes of the main agent: `edit` and `write` when they change a note of its own project, while memory is on, see [memory.md](memory.md).
- Always: `bash`, all other calls of `edit` and `write`, `web_search`, `web_fetch`, all MCP tools, `subagent` when it starts one with `cwd`, which names its folder, and starting a background command or a watcher with a command.

## Answer a question

Click **Allow** or **Reject** to answer, or choose with **↑** or **↓** and press **enter**.
A click answers only when you press and release on the same choice after the question has been visible for half a second.
If the window is too small to show the choices, enlarge it to allow the call.
**esc** or **ctrl+c** rejects.
Rejecting a call stops the run, so you can say what to do instead.
Text that you type while a question is open goes to the input box.
After that, choose again before **enter** answers.
Changes of files show their diff, and hidden characters are made visible.
When a link in the path of a file or of a subagent's folder leads somewhere else, the question names that place.

## Auto mode

The classifier is the model of the session, with little or no thinking.
Choose another one in `/permissions`.
It sees your messages, the earlier calls and the pending call, and answers whether the call is safe.
Reading, building, testing and changes in the working directory are normally approved.
So are starting a subagent in a git worktree of the project and its changes there, and deleting single notes of the main agent, see [memory.md](memory.md).
Deleting anything else outside of the working directory, deleting all notes at once, starting a subagent outside of the project, running downloaded code, publishing, and changing sai's own files are flagged, unless you asked for exactly that.
Sending secrets or code to a place that you did not name, and that is no git remote of the project, is always flagged.
When it does not answer within 30 seconds, its answer is unclear, or a call has more than 20 KB of arguments, such as a long new file, sai asks you.

The question about a flagged call waits 30 seconds for you and shows how long is left.
Any input in sai starts them again.
Without one, sai rejects the call, and the run goes on with other work.
A question about a call that the classifier could not judge has no time limit, and neither has one in manual mode.

## Without an interface

`sai -p` cannot ask.
In the modes manual and auto, it rejects calls that would need your answer and the run goes on.
For a script that has to change files, use `sai -p --permissions yolo` in a folder or container where that is safe.
