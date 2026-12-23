# Changelog

## [1.2.0](https://github.com/steveimm/sai/compare/v1.1.0...v1.2.0) (2026-12-23)


### Features

* a model can have a name that is shown instead of its ID ([23e4413](https://github.com/steveimm/sai/commit/23e44136818df476c9b7049e08c39ba27426273a))
* add a model and its server with /provider ([#29](https://github.com/steveimm/sai/issues/29)) ([23e4413](https://github.com/steveimm/sai/commit/23e44136818df476c9b7049e08c39ba27426273a))
* keep the skills that come with sai in ~/.sai/skills ([#24](https://github.com/steveimm/sai/issues/24)) ([73ef69c](https://github.com/steveimm/sai/commit/73ef69ca000e77b5512d40b916c65c68ae0d79c1))
* leave a margin on the left, as wide as the one on the right ([#25](https://github.com/steveimm/sai/issues/25)) ([f2ea9fd](https://github.com/steveimm/sai/commit/f2ea9fd4a8c8c7d137a6b091dcaac96616e44dd5))
* name the skills and MCP servers in the header ([#26](https://github.com/steveimm/sai/issues/26)) ([147c61d](https://github.com/steveimm/sai/commit/147c61d8dd37fb4adb6b014fe1ab2a28fc7789b5))
* search in /help ([#28](https://github.com/steveimm/sai/issues/28)) ([5aa23f4](https://github.com/steveimm/sai/commit/5aa23f4afb9443f28699e518b510814ab2b4ff96))
* wait with background tasks instead of sleep ([#23](https://github.com/steveimm/sai/issues/23)) ([ed0269f](https://github.com/steveimm/sai/commit/ed0269f20e37f1192c62c6581f20d996a9dc5237))

## [1.1.0](https://github.com/steveimm/sai/compare/v1.0.0...v1.1.0) (2026-12-23)


### Features

* blink the icon of a running tool call ([#4](https://github.com/steveimm/sai/issues/4)) ([931928a](https://github.com/steveimm/sai/commit/931928acef3a5804cd43d79faa2c40815e69ed74))
* close open details with a click anywhere in them ([c396029](https://github.com/steveimm/sai/commit/c3960295e3905a4677268c1874ee47d24daddb2d))
* close the pinned message with ctrl+d ([#5](https://github.com/steveimm/sai/issues/5)) ([924b195](https://github.com/steveimm/sai/commit/924b195bf28540779ace2d08725139a46f817c4f))
* go back and branch with /tree, which replaces /fork and /rewind ([#8](https://github.com/steveimm/sai/issues/8)) ([50bb146](https://github.com/steveimm/sai/commit/50bb146bc6211ba3b8f436af7ad291261435718f))
* load a changed configuration with /reload ([#20](https://github.com/steveimm/sai/issues/20)) ([4379be8](https://github.com/steveimm/sai/commit/4379be88a880ee98f4ad286df2c8737e4e61c8f7))
* load MCP tools on demand with tool_search ([#18](https://github.com/steveimm/sai/issues/18)) ([8116ba9](https://github.com/steveimm/sai/commit/8116ba990e58fda1a704cc44fdc783b463649c02))
* name a session with /rename ([#17](https://github.com/steveimm/sai/issues/17)) ([94a8b3a](https://github.com/steveimm/sai/commit/94a8b3a5f8e12332bf62f6d46586ee3b69f3f2f3))
* ship the coding rules as the skill coding instead of in every prompt ([#9](https://github.com/steveimm/sai/issues/9)) ([18567c6](https://github.com/steveimm/sai/commit/18567c695607c07754cc1d7008edbbe6c6a9670a))
* show a larger logo in shades of blue ([#19](https://github.com/steveimm/sai/issues/19)) ([26e025a](https://github.com/steveimm/sai/commit/26e025a779e14a841d2ce3624b638627b708348d))
* show in the input box what can follow a command ([#15](https://github.com/steveimm/sai/issues/15)) ([8fc434d](https://github.com/steveimm/sai/commit/8fc434d7db358b212b57ec01e41a2fa7f50cdfdd))
* show or hide thinking with ctrl+t ([#12](https://github.com/steveimm/sai/issues/12)) ([458d68c](https://github.com/steveimm/sai/commit/458d68c64a0198974d74cf1d6c6925e130aaf97d))
* summarize the session with /recap ([#13](https://github.com/steveimm/sai/issues/13)) ([b4726c1](https://github.com/steveimm/sai/commit/b4726c131b84c1739bbe9a9168d87758ea4e7ef6))
* use skills with /skill:&lt;name&gt; ([#16](https://github.com/steveimm/sai/issues/16)) ([abcd7d5](https://github.com/steveimm/sai/commit/abcd7d55c9ce099ebc9fdae1f8e7cea9cce5767a))


### Bug Fixes

* keep details open that you opened while the agent works ([#7](https://github.com/steveimm/sai/issues/7)) ([c396029](https://github.com/steveimm/sai/commit/c3960295e3905a4677268c1874ee47d24daddb2d))
* keep the header at the top of continued sessions ([#6](https://github.com/steveimm/sai/issues/6)) ([aad177e](https://github.com/steveimm/sai/commit/aad177e853533481de3e4de08116b8a9363cec71))
* show headings without their number signs ([#3](https://github.com/steveimm/sai/issues/3)) ([b9385a7](https://github.com/steveimm/sai/commit/b9385a79a670a13a880ae6fbf12b2112e0daeab0))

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
