# Changelog

## [1.2.0](https://github.com/steveimm/sai/compare/v1.1.0...v1.2.0) (2026-12-23)


### Features

* a model can have a name that is shown instead of its ID ([ade9273](https://github.com/steveimm/sai/commit/ade92732509bf16e083c45946dd77771a0ce8a83))
* add a model and its server with /provider ([#29](https://github.com/steveimm/sai/issues/29)) ([ade9273](https://github.com/steveimm/sai/commit/ade92732509bf16e083c45946dd77771a0ce8a83))
* keep the skills that come with sai in ~/.sai/skills ([#24](https://github.com/steveimm/sai/issues/24)) ([d0a4d4a](https://github.com/steveimm/sai/commit/d0a4d4a7bbfa21ffd58313155f73326cb8033e5d))
* leave a margin on the left, as wide as the one on the right ([#25](https://github.com/steveimm/sai/issues/25)) ([ad4b600](https://github.com/steveimm/sai/commit/ad4b6004f76041cb4fe7ab71f797b534d9381c20))
* name the skills and MCP servers in the header ([#26](https://github.com/steveimm/sai/issues/26)) ([32c0e0e](https://github.com/steveimm/sai/commit/32c0e0e1a0604eac45d4bf9bf1a37138a289e6e4))
* search in /help ([#28](https://github.com/steveimm/sai/issues/28)) ([46785ac](https://github.com/steveimm/sai/commit/46785ac18e310057976845af8a1ebb90b655b72b))
* show the limits of the Claude plan ([#37](https://github.com/steveimm/sai/issues/37)) ([15d5409](https://github.com/steveimm/sai/commit/15d540976a1385c3cf0b07722a4cb3ac02e84a87))
* show what a session has cost ([#36](https://github.com/steveimm/sai/issues/36)) ([81ec9ca](https://github.com/steveimm/sai/commit/81ec9cae56517cae722631967df6905d08eb3394))
* use the models of Claude Code with /provider claude-code ([#33](https://github.com/steveimm/sai/issues/33)) ([dafc012](https://github.com/steveimm/sai/commit/dafc0120ddeb9ff63f840221a353605caf021795))
* wait with background tasks instead of sleep ([#23](https://github.com/steveimm/sai/issues/23)) ([0b00f17](https://github.com/steveimm/sai/commit/0b00f1708ef5c94fd2dfaeae502bef7e9025dc4b))


### Bug Fixes

* start sai -p without waiting for servers that it does not use ([#34](https://github.com/steveimm/sai/issues/34)) ([6b48a37](https://github.com/steveimm/sai/commit/6b48a379cc74bda90f84f04cd45bce9445ff4fa6))

## [1.1.0](https://github.com/steveimm/sai/compare/v1.0.0...v1.1.0) (2026-12-23)


### Features

* blink the icon of a running tool call ([#4](https://github.com/steveimm/sai/issues/4)) ([e14cd6e](https://github.com/steveimm/sai/commit/e14cd6ef7ed7c04d3d2bb2bdebeb7535b404445c))
* close open details with a click anywhere in them ([f684eb3](https://github.com/steveimm/sai/commit/f684eb3beb55b46009699325f5a2d4c05bb76ac6))
* close the pinned message with ctrl+d ([#5](https://github.com/steveimm/sai/issues/5)) ([5ab61f6](https://github.com/steveimm/sai/commit/5ab61f6fe744718024c7e6485554c681971f0a64))
* go back and branch with /tree, which replaces /fork and /rewind ([#8](https://github.com/steveimm/sai/issues/8)) ([1629b9e](https://github.com/steveimm/sai/commit/1629b9e740c155c30303ed214226785523e1b974))
* load a changed configuration with /reload ([#20](https://github.com/steveimm/sai/issues/20)) ([abcc982](https://github.com/steveimm/sai/commit/abcc9820e22acc10ba09477940ac672cd26443f6))
* load MCP tools on demand with tool_search ([#18](https://github.com/steveimm/sai/issues/18)) ([2fc17ab](https://github.com/steveimm/sai/commit/2fc17ab1dd9cda44fc491e6f7bc14b66eceef70b))
* name a session with /rename ([#17](https://github.com/steveimm/sai/issues/17)) ([74e7eda](https://github.com/steveimm/sai/commit/74e7edafe1d1923079b8c93ab6ee6a91c06408d8))
* ship the coding rules as the skill coding instead of in every prompt ([#9](https://github.com/steveimm/sai/issues/9)) ([68d6bc5](https://github.com/steveimm/sai/commit/68d6bc550927f73a40b7d89166dc4ba0efe57d5f))
* show a larger logo in shades of blue ([#19](https://github.com/steveimm/sai/issues/19)) ([a719db2](https://github.com/steveimm/sai/commit/a719db28bd527404f5ee11c0b6303610981faa19))
* show in the input box what can follow a command ([#15](https://github.com/steveimm/sai/issues/15)) ([1b88d6e](https://github.com/steveimm/sai/commit/1b88d6e583e675c6319284a3f481c8c9a463ad28))
* show or hide thinking with ctrl+t ([#12](https://github.com/steveimm/sai/issues/12)) ([712150d](https://github.com/steveimm/sai/commit/712150d94028fb29bdc2ae1023d65ecb07f257e5))
* summarize the session with /recap ([#13](https://github.com/steveimm/sai/issues/13)) ([cbe464d](https://github.com/steveimm/sai/commit/cbe464da668873571cd3a444816c74bc60762419))
* use skills with /skill:&lt;name&gt; ([#16](https://github.com/steveimm/sai/issues/16)) ([bff6e21](https://github.com/steveimm/sai/commit/bff6e21caa7cd68a799b2c57d54e6e057607bd57))


### Bug Fixes

* keep details open that you opened while the agent works ([#7](https://github.com/steveimm/sai/issues/7)) ([f684eb3](https://github.com/steveimm/sai/commit/f684eb3beb55b46009699325f5a2d4c05bb76ac6))
* keep the header at the top of continued sessions ([#6](https://github.com/steveimm/sai/issues/6)) ([854ef54](https://github.com/steveimm/sai/commit/854ef54045f32a078c9980695d6e9573800067cd))
* show headings without their number signs ([#3](https://github.com/steveimm/sai/issues/3)) ([cf77ff8](https://github.com/steveimm/sai/commit/cf77ff87fad3682421a84bf240b5d7d1859153cf))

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
