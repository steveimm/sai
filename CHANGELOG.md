# Changelog

## 1.0.0 (2026-12-23)

### Features

**Models**

- Works with any OpenAI-compatible Chat Completions endpoint, and asks it which models it has.
- `/model` and `/effort` change the model and how much it thinks, also with **ctrl+l** and **shift+tab**.
- Long conversations are summarized before they fill the context window. `/compact` does it at any time.
- `/usage` shows what fills the context window, and the requests and tokens of the session by model.

**Tools**

- `read`, `grep`, `find`, `bash`, `edit`, `write`, `web_search` and `web_fetch`.
- Reads, searches and commands of one response run at the same time.
- Subagents work on their own tasks in the background, with transcripts that you can open.
- Background commands, watchers and reminders. **alt+b** moves a running command to the background.
- MCP servers over stdio and HTTP, from the `mcp.json` files of the project and of the user.
- `AGENTS.md` files and skills, and `/skills` to see which skills were found.
- Permission modes yolo, manual and auto, where auto asks a classifier model first.

**Interface**

- Full screen with markdown, syntax highlighting, diffs, mouse selection and a scroll bar.
- Finished calls fold into one line, such as "Read 2 files, ran 1 command".
- `/btw` asks side questions in a panel while the agent works. `/pin` keeps a message in the same panel.
- Messages that you send while the agent works wait in a queue.
- `!` runs a command yourself, `@` completes files, and images can be pasted.
- The input remembers what you typed in each folder.

**Sessions**

- Every session is saved. `sai -c` and `sai --resume` continue one.
- `/rewind` goes back to an earlier message, `/fork` continues in a copy, and `/cd` continues in another folder.

**Scripts and setup**

- `sai -p` answers one prompt without the interface.
- The agent can answer questions about sai and set it up.
- An install script for Linux and macOS on Apple Silicon, and `sai update`.
