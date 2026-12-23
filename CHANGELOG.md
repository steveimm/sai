# Changelog

Changes that a user notices, the newest version first.
Versions follow [Semantic Versioning](https://semver.org/).

## 1.0.0 (2026-12-23)

### Features

**Models**

- Works with any OpenAI-compatible Chat Completions endpoint, and asks it which models it has.
- Past reasoning goes back in the field it arrived in, and requests only grow at their end, so servers can reuse what they have processed.
- `/model` and `/effort` change the model and how much it thinks, also with **ctrl+l** and **shift+tab**.
- Long conversations are summarized before they fill the context window, with an optional prompt of your own. `/compact` does it at any time.
- `/usage` shows what fills the context window, and the requests and tokens of the session by model.

**Tools**

- `read`, `grep`, `find`, `bash`, `edit`, `write`, `web_search` and `web_fetch`. Search uses the engine of ripgrep, which is part of the program.
- Reads, searches and commands of one response run at the same time.
- Subagents work on their own tasks in the background, with transcripts that you can open.
- Background commands, watchers and reminders. **alt+b** moves a running command to the background.
- MCP servers over stdio and HTTP, from the `mcp.json` files of the project and of the user.
- `AGENTS.md` files and skills, and `/skills` to see which skills were found.
- Permission modes yolo, manual and auto, where auto asks a classifier model first.
- A run ends when the model makes the same call 12 times in a row.

**Interface**

- Full screen with markdown, syntax highlighting, diffs, mouse selection and a scroll bar.
- Finished calls fold into one line, such as "Read 2 files, ran 1 command", so the conversation reads as a timeline.
- `/btw` asks side questions in a panel while the agent works. `/pin` keeps a message in the same panel.
- Messages that you send while the agent works wait in a queue, reach it after its current calls or once it is done, or interrupt it.
- `!` runs a command yourself, `@` completes files, and images can be pasted.
- The input remembers what you typed in each folder, also drafts that were not sent.

**Sessions**

- Every session is saved. `sai -c` and `sai --resume` continue one.
- `/rewind` goes back to an earlier message, `/fork` continues in a copy, and `/cd` continues in another folder.

**Scripts and setup**

- `sai -p` answers one prompt without the interface.
- Guides for all features are part of the program, so the agent can answer questions about sai and set it up.
- An install script for Linux and macOS on Apple Silicon, and `sai update`.
