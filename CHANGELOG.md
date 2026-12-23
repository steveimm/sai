# Changelog

All notable changes to sai are listed here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Agent for any OpenAI-compatible Chat Completions endpoint, with past reasoning sent back in the field it arrived in.
- Status line with the model, effort, folder and tokens in the context window.
- Timeline of short messages, with finished calls between them folded into one line such as "Read 2 files, ran 1 command".
- Independent tool calls of one response run at the same time.
- A run ends when the model makes the same call 12 times in a row.
- Full-screen interface with markdown, syntax highlighting, diffs, mouse selection, a scroll bar and sticky prompts.
- `/btw` to ask side questions about the conversation while the agent works.
- Panel on the right for the side chat or a pinned message, and a line to drag for its width.
- Text search with the engine of ripgrep, which is part of the binary.
- Tools: `read`, `grep`, `find`, `bash`, `edit`, `write`, `web_search`, `web_fetch`, `subagent`, `bg_process` and `bg_watch`.
- MCP servers over stdio and HTTP as additional tools, from `mcp.json` files of the project and of the user.
- Subagents that run in the background, with their own transcripts.
- Background commands, watchers and reminders, and `alt+b` to move a running command to the background.
- Permission modes yolo, manual and auto, where auto asks a classifier model first, and `--permissions` to set the mode for one run.
- `/usage` to see what fills the context window, and the requests and tokens of the session by model.
- Automatic compaction with an optional custom prompt, and `/compact` with a focus.
- `/fork` to continue in a copy of a session.
- `/rewind` and `esc` twice to go back to an earlier message. Files stay as they are.
- Sessions that can be continued with `sai -c` and `sai --resume`, and `/cd` to continue in another folder.
- Input history for each folder, also with drafts that were not sent.
- Message queue with steering, follow-up and force send.
- Skills and `AGENTS.md` files, and `/skills` to see which skills were found.
- Guides for all features in `docs`, which are part of the program, so the agent can answer questions about sai and set it up.
- `sai -p` to answer one prompt without the interface.
- `sai update` and an install script.
