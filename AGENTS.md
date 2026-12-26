# Working on sai

sai is a lean, opinionated coding agent for the terminal and the browser, written in Rust.
It follows the philosophy of [pi](https://github.com/earendil-works/pi) and the look of [codex](https://github.com/openai/codex).
This file holds the rules and the reasons behind the structure.
Read it before you change anything.

## Principles

- **Few features, each finished.**
  Add only what the user of this repository asks for.
  No plugins, themes, telemetry or settings for taste.
  The one exception is the choice between light, dark and the system in the browser.
- **Any OpenAI-compatible endpoint.**
  Never require a feature that only one server has.
  What a server may lack has a fallback.
  Claude Code is the only other kind of provider, and its process and protocol stay in `src/llm/claude`.
- **The prompt prefix is stable.**
  A request repeats the previous one and adds to its end.
  This keeps the KV cache of local servers valid.
- **Nothing is lost.**
  What the user typed returns to the input box when it was not sent.
  What the agent did is in the session file.
  Only the form of `/env` drops what was typed after `esc`, because it can be a key.
- **Boring code.**
  Take the simplest solution that is robust.
  No special case for one server, model or input.

## Structure

```text
src/main.rs            command line, chooses between interface, print mode, update, sai mcp, sai skill and sai serve
src/start.rs           what both modes need to start: shared state, session, model, a watch for panics
src/print.rs           sai -p
src/update.rs          sai update, runs the embedded install.sh

src/cli/mod.rs         what sai mcp and sai skill share
src/cli/mcp.rs         sai mcp
src/cli/skill.rs       sai skill
src/cli/source.rs      finds the skills in a folder or a git repository
src/cli/installed.rs   copies a skill, replaces it as a whole, and knows where it came from

src/config.rs          config.toml (written by the user, /provider and /env) and state.json (written by sai)
src/setup.rs           what /provider does: finds the server and adds the model to config.toml
src/variables.rs       what /env does: changes one variable in the text of config.toml
src/session.rs         session files
src/docs.rs            puts the guides of docs/ into ~/.sai/docs and the skills of skills/ into ~/.sai/skills
src/files.rs           private folders and files, and safe ways to read and replace a file
src/find.rs            lists the files of a folder without the ignored ones, and finds them by name
src/http.rs            HTTP client and event streams, for models, MCP servers and web pages
src/diff.rs            compares two texts by line
src/text.rs            small text helpers, always look here first

src/agent/mod.rs       the agent loop, message queue, interruption
src/agent/calls.rs     approves and runs the tool calls of a response
src/agent/compact.rs   compaction
src/agent/recap.rs     the summary of /recap, which is made next to a run
src/agent/permissions.rs  permission modes and the classifier
src/agent/subagent.rs  runs, pauses and resumes subagents and delivers their answers
src/agent/side.rs      answers the side questions of /btw
src/agent/events.rs    the events from the agents to the interface, and their queue
src/agent/prompt.rs    system prompt, AGENTS.md files, skills
src/agent/memory.rs    the notes of a project: their folder, their list and what the model hears of them
src/agent/prompts/*.md texts for the model

src/llm/mod.rs         request body, streaming, retries, error classes
src/llm/message.rs     conversation types and their conversion to Chat Completions messages
src/llm/claude/mod.rs  Claude Code as a provider: which of its sessions goes on and what it still has to get
src/llm/claude/process.rs  a running `claude`, its options and its protocol
src/llm/claude/convert.rs  messages, tools and instructions in the format of Claude
src/llm/claude/reply.rs    reads an answer from its events
src/llm/claude/limits.rs   how much of the limits of the plan is used up
src/process/exec.rs    runs shell commands in their own session
src/process/background.rs  background processes and watchers
src/process/log.rs     the logs of MCP and language servers
src/mcp/mod.rs         MCP client for stdio and HTTP, with files.rs for the mcp.json files
src/tools/             one file per tool, or per group of similar tools

src/tui/app.rs         state of the interface, event loop, keys, mouse, layout
src/tui/commands.rs    slash commands and the content of all dialogs without a file of their own
src/tui/usage.rs       content of /usage
src/tui/tree.rs        content of /tree, and where the conversation continues from each row
src/tui/transcript.rs  list of cells with scrolling, selection and the live response
src/tui/cell.rs        how each kind of cell looks
src/tui/panel.rs       the column on the right with the side chat or the pinned message
src/tui/dialog.rs      dialog frame, list, pager, approval question
src/tui/form.rs        fields to fill in
src/tui/provider.rs    the form of /provider
src/tui/variables.rs   the list and the form of /env
src/tui/scrollbar.rs   scroll bar of the transcript and the pager
src/tui/composer.rs    input box, draft.rs has its text and images, complete.rs its popup
src/tui/history.rs     what the user typed, for later sessions
src/tui/editor.rs      edits a text in $EDITOR
src/tui/markdown/      markdown, with table.rs for tables and stream.rs for unfinished text
src/tui/diff.rs, highlight.rs, row.rs, theme.rs, terminal.rs, clipboard.rs

src/web/mod.rs         sai serve
src/web/server.rs      connections, the login and the rules of security
src/web/page.rs        the files of the page, which build.rs embeds
src/web/api.rs         the requests of the page and their handlers
src/web/projects.rs    all open projects: opens, lists and closes them
src/web/project.rs     one project: its folder, its paths and what runs for it
src/web/tab.rs         the WebSocket of one tab and its messages
src/web/pane.rs        sai in a pseudo-terminal, with modes.rs for what a later tab has to hear
src/web/watch.rs       tells a tab what has changed on disk
src/web/git.rs         runs git, and its state for all tabs
src/web/hidden.rs      the repository below ~/.sai for a folder that has none
src/web/changes.rs     lists, compares, stages, commits, pushes and pulls changes
src/web/branches.rs    lists, switches and creates branches
src/web/files.rs       lists, reads, saves, creates, renames and deletes files
src/web/search.rs      searches in all files, and replaces what the page has shown
src/web/names.rs       finds a file by a part of its name, or by a path in the output of sai
src/web/language/mod.rs      the language servers that sai knows, and the connection of a tab to one
src/web/language/process.rs  a running language server, which stays while its pages come and go
src/web/language/programs.rs  finds, installs, updates and removes their programs, and what the view shows of them
src/web/language/download.rs  where each program comes from, its checksum and its archive
src/web/language/disk.rs     tells the language servers what has changed on disk
src/web/language/environment.rs  finds the Python environments, and which one counts for a part of a project
src/web/types.rs       writes the types of the page

web/src/main.tsx       starts the page
web/src/layout.tsx     the strip and the panes, with kept.tsx for views that stay while they are hidden
web/src/bar.tsx        the bar at the top
web/src/folders.tsx    the list of folders, to open and close them
web/src/border.tsx     the line between two panes, which changes their size
web/src/bottom.tsx     the pane at the bottom
web/src/panes.ts       mode, view, and which panes are open and how large
web/src/theme.ts       light, dark or as the system, with public/theme.js for the first moment
web/src/middle.tsx     the tabs in the middle and the view of the selected one
web/src/tabs.ts        the open tabs, one of which can be the preview
web/src/documents.ts   the open files: their text, saving and conflicts
web/src/unsaved.ts     which files have unsaved text, and its copy in the browser
web/src/sai.tsx        the pane of sai, with paste.ts for what is pasted there
web/src/links.ts       the paths in the output of sai that open a file
web/src/mention.ts     names the selected lines in the input of sai
web/src/server.ts      token, requests, the WebSocket and what has changed on disk
web/src/keys.ts        every shortcut of the page
web/src/codemirror.ts  colors and extensions of every view with code
web/src/syntaxes.ts    the language of a file by its name, with own-syntaxes.ts for those that CodeMirror does not have
web/src/names.ts       colors names by the code around them, and has the kinds that tokens.ts takes from a language server
web/src/jumps.ts       the places before each jump, to go back to them
web/src/languages.ts   which language server knows a file
web/src/features.ts    all that a language server adds to a view, which is loaded with its first file
web/src/language.ts    the connection to a language server, its state and the documents that it has open
web/src/errors.ts, completion.ts, symbols.ts  what it finds, completes, and where names are defined and used
web/src/edits.ts       applies the changes that a server proposes, for rename.ts, fixes.ts and an import
web/src/code-menu.ts   the menu of a right click in the code
web/src/documentation.ts  cleans and colors its texts
web/src/note.ts, tooltips.ts  a short text in the code, and the look of everything above it
web/src/line.tsx       the line at the bottom, with the branch and the state of a language server
web/src/environments.tsx  chooses the Python environment
web/src/below.tsx      what a language server shows there, and its list in the pane at the bottom
web/src/paths.ts       the parts of a path
web/src/remembered.ts  signals that survive a reload, with a check of what was stored
web/src/files.tsx, search.tsx, changes.tsx, servers.tsx  the views on the left
web/src/programs.ts    which language servers are installed and run, for servers.tsx and below.tsx
web/src/names.tsx      opens a file by its name
web/src/branches.tsx   switches to a branch
web/src/picker.tsx     the list with a field that both have
web/src/fields.tsx     the fields and switches of a search, for the project and for find.tsx, which searches in one file
web/src/button.tsx     a button that is only an icon
web/src/small.tsx      such a button in a list that moves, which acts only on what the user has seen
web/src/problem.tsx    says why something was not done
web/src/rows.tsx       a long list of which only the rows on screen exist
web/src/found.tsx      the names and matches in such a list
web/src/icons.ts       which icon a file has, with file-icon.tsx to show it
web/file-icons.ts      the chosen icons, read from their package during the build
web/src/menu.tsx, dialog.tsx                the menu of a right click, and a question
web/src/notices.tsx    what the views in the middle say about a file, such as a conflict
web/src/editor.tsx, diff.tsx                the views in the middle
web/src/columns.tsx    two texts in one or two editors, with the buttons to take back a change
web/src/compare.ts     finds what differs between two texts
```

### Where code belongs

- `src` has the ways to start sai, the files on disk and helpers that several folders use.
  Everything else is in the folder of its topic, whose main file is `mod.rs`.
- A file is named after its one job.
  Code goes where a reader looks for that job, not where it was first needed.
- Every tool of the model has its definition, arguments and `run` in `src/tools`.
  What also works without the tool, such as background processes, is a module of the engine.
- The engine never uses `crate::tui`.
  Print mode runs without the interface.
- The engine and `src/tui` never use `crate::web`, and `src/web` never uses `crate::tui`.
  The browser shows sai as a program in a terminal.

### How the parts talk

- `Agent` owns the conversation.
  The interface calls its methods and never changes the session itself, except through `Agent::push`.
- An agent reports through `Event`s in one queue, tagged with its ID.
  Subagents are agents too and use the same queue.
  An event has only what is new, or replaces the unread one before it.
  So the queue stays small while nobody reads it.
  See `Events::send`.
- `Agent::drive` is the only place where runs of the main agent start.
  Everything else changes the queue and wakes it.
- Each message of the user in the queue has its own `Delivery`.
  The queue is in the order in which its messages are sent, so a steering message goes in front of the follow-ups, see `Agent::submit`.
  A follow-up that starts a run has nothing to wait for, so it becomes a steering message, and none can overtake it.
- A subagent can run many times.
  `Subagent::send` and `Subagent::submit` are the only ways to write to one, for the main agent and for the user.
  Both start it again when it does not run, see `Subagent::go_on`.
  A run needs a moment to end, and a message can arrive in it.
  So `subagent::finish` looks for messages under the same lock, and the subagent goes on when there is one.
  What it has answered until then is delivered below the answer after that.
  After a rejected call, only a message of the user makes it go on, and what the main agent has written meanwhile is dropped.
  What the user takes back goes through `Subagent::take_queue`, so one that waited only for this message does not start.
  When its run has read nothing yet, because it compacts first, the run is interrupted and nothing is delivered.
- When a saved session is opened, `subagent::reopen` makes normal subagents of its transcripts, so nothing else has to know that sai was restarted.
  One that has not delivered its work is paused, and none starts by itself.
  Its model may not be listed yet, so it gets it later, see `Agent::refresh_model`.
  The model named with `-m` is only for the main agent, see `start::choose_for_subagent`.
- A subagent can work in another folder than the main agent, such as a git worktree.
  sai does not create or remove such a folder.
  Its choice needs approval, because later changes in it count as allowed and its instructions are followed, see `tools::needs_approval`.
  The system prompt is for this folder, but names the MCP servers of the main agent's folder, because all agents share them.
  When the folder is gone, the next run goes on in that of the main agent, and both hear of it, see `Subagent::ensure_folder`.
- What the main agent writes to a subagent is a `Message::Task`, and what the user writes is a `Message::User`.
  The model and the classifier have to tell them apart, because only the user can give permission.
- The side chat is an agent too, with a session of its own.
  It reads the conversation of the main agent and never changes it.
  Its calls run like those of any agent, but only the tools that read, see `tools::is_allowed`.
  Every other call gets a result that says so, in every permission mode and without a question to the user.
  `tool_search` is one of these, because it would change the tools of the main agent.
- The model, the folder and the tools of the side chat are those of the main agent when a question is asked.
  `Agent::choice` of the side chat is only a copy, which the classifier needs.
  A question that fails is left with a `Branch`, because one that the server refuses would make all later ones fail too.
- **ctrl+x** gives the side chat another agent with a session of its own, so nothing has to be taken out of the old one.
- A recap is no run, and neither waits for the other, see `Agent::start_recap`.
  It changes nothing that belongs to the run: its retries are in `Recap`, its end is `Event::RecapEnded`, and its tokens are not counted live.
  `esc` stops the run first, then a command with `!`, and only then the recap.
  So a recap does not change what `esc` does to the others, and the status line shows the key where it acts.
- `Shared` holds what all agents have in common.
  It never holds the state of one agent.
- What the user turns on or off in `/skills` and `/mcp` is in `state.json`, by the path of the `SKILL.md` or by the `mcp.json` and the name.
  The files stay as they are, because others can share them.
  `prompt::skills` and `mcp::files::read` apply it, so all of sai agrees.
  Both return what is off too, because it still hides what has the same name further away.
  Whoever uses a skill has to look at `Skill::is_off`.
  A choice for a server is stored when its file says the opposite, and stays when the file changes later, see `Definition::is_chosen`.
  `sai mcp` and `sai skill` forget it when they install or remove, or the next one with this name would be off from the start.
  A sai that runs does not hear of that, because it reads `state.json` only at its start.
- The agent can run several `sai mcp` at once, so `mcp.json` and `state.json` are read and replaced under a lock, see `files::lock`.
  It waits only for a moment, because a folder that stays locked would freeze the interface.
- A panic in any thread ends sai, see `start::watch_panics`.
  tokio only ends the task, and everything that waits for it would wait forever.
- `App::shown` is the agent on screen.
  What the user types, the skills, the queue, the model, the effort and the status line are about this one, and everything else is about the main agent.
- A command with `!` always belongs to the main agent.
  A subagent has no `drive` that stores the output between its runs, and the end of a run stops all its commands.
- The interface builds each transcript from session entries, live or loaded, with the same code.
  Text that streams in is shown in live cells, which the finished entry replaces.

## Rules that are easy to break

### Model requests

- Past reasoning goes back in the field it arrived in, byte for byte.
  See `Reasoning` and `to_wire`.
  So does the `extra_content` of a tool call, without which Gemini rejects the next request.
- Never change or reorder earlier messages.
  Changing facts, such as finished tasks or a new folder, are new messages.
- When a server refuses a request with new images, it is sent once more without them, see `Agent::request`.
  Before that, sai tries again after a 500 and compacts what is too long, because the images may not be the reason.
  An answer without the images is marked with `without_images`, and `Session::context` leaves these images out from then on.
  The server never accepted them, so this changes no message that it knows.
- The system prompt changes only with the folder or the model, and with `/reload`.
  It has the date, but no time and no version of sai.
- The list of tools stands in front of the conversation, so each change of it makes the server process everything again.
  Only `tool_search`, `/tree`, a change of the servers in `mcp.json` or `/mcp`, a server that connects late and the restart of a server by the user may change it.
  Loaded tools go to its end.
  See `tools::definitions`.
- The system prompt names the servers with tools on demand, and never whether they work.
  When they change, the model gets a message, see `Agent::changed_servers`.
- It names the skills too, and a change of them is a message for the same reason, see `Agent::changed_skills`.
  Each agent compares the skills that count now in its folder with the last list in its conversation, or with its system prompt.
  So several changes are one message, one that is taken back is none, and a branch or a compacted conversation hears what it lacks.
  `Shared::skills` has those that count now, so no request reads the folders.
  It is read for each system prompt, and again by `/reload` and when `/skills` opens or turns one on or off, see `Shared::update_skills`.
- The system prompt has the instructions for memory and names the folder of the notes, but never which notes exist.
  The list is a message, as is that memory was turned on or off, see `Agent::changed_memory`.
  It is compared with the last such message in the conversation, or with the system prompt, which stands for memory without notes.
  After a compaction, the model is told again when it was ever told, because the summary can repeat what no longer counts.
  When memory is off, a call that names the folder of the notes counts like such a message, because models imitate their earlier calls.
  It has to be older than the system prompt, or the user could not ask for a note while memory is off.
- The message has the instructions when neither the system prompt nor a message since the last "off" has them for this folder.
- The notes are read with the system prompt, after a compaction and after `/tree`, and not after each change,
  because the model knows what it has written.
  `Place::memory` keeps them when memory is turned off, until the model hears of that.
  So turning it off and on again before the next request is no news, also when the model has written a note since.
  A deletion by the user reads them again and is always told, because the note can be one that no list had.
- A request waits only for the servers of tools that it declares, see `Mcp::ready`.
  `tool_search` gives all others the same time, and waits longer only when nothing fits.
- Reads, searches, commands and read-only MCP tools of one response run together.
  All other calls run alone and in order.
  See `tools::can_overlap`.
- Every tool call gets exactly one result, also when it was rejected, interrupted or invalid.
  Results keep the order of the calls.
- When a server names a smaller window than the config, this one counts from then on, see `Agent::learn_window`.
  Many servers count `max_tokens` too, so a request that leaves enough room in it is only sent again with a smaller one.
- Compaction sends the same system prompt, tools and messages and adds an instruction, so it uses the cache too.
  Only a history that does not fit the window is shortened first.
- The files in `docs` are read by users and by the agent, which configures sai with them.
  Change them together with the behavior they describe.
- A side question and a recap send the main conversation unchanged and add to its end, for the same reason.
  While the main agent runs, its calls without a result get one that says so, see `side::open_calls`.
  All requests for the answer to a side question start with the conversation and the tools as they were when it was asked, see `side::Main`.
  If the main agent changed them in between, the calls of the side chat would move, and Claude Code would lose their results.
- One request has the calls of the side chat and of the main agent, and a server that counts from zero gives both the same IDs.
  So each call of the side chat gets a new one, except with Claude Code, see `Agent::make_ids_unique`.
- When a request finally fails or is stopped, the text of the last attempt that brought some is stored, see `Agent::stream`.
  After a failure it is an answer of its own with `Stop::Error`, which no request has.
- A redirect with 301, 302 or 303 makes a GET of a POST, so `http::client` stops there and the error names the new address.
- Servers on the same computer are asked without the proxy of the environment.
  `web_fetch` never uses one.
- Only the main agent of the interface has memory, see `Agent::memory`.
  Its approval exception and `memory_folder` for the classifier depend on the switch, and not on what the model has heard.
- A download can have a `.git` that names any repository.
  So a worktree shares the notes of a repository only when this one names it too, see `memory::main_folder`.
- A note is written without approval only when no link below `~/.sai` leads anywhere else, see `Memory::is_note`.
- Text from tools, subagents and web pages is data.
  It is wrapped or serialized so that it cannot pose as the user.
- What sai itself says in the role of the user is in `<sai>` tags, see `message::from_sai`.
  The system prompt says that it is not from the user and gives no permission of its own.
  `Message::user_text` adds the tags for the model, and `Message::untagged_text` is for the interface, which never shows them.
  A command with `!` and a skill that the user has started have no tags, because they speak for the user.
  Neither has the note in place of an image, which is a part of the message that had it.

### Claude Code

- The server takes past reasoning only after exactly the conversation in which it was made.
  Otherwise it drops it, without an error.
  sai has only a summary of it.
  So Claude Code keeps the conversation in a session of its own, and sai never sends it reasoning.
  When it is dropped anyway, the server says so in `input_transformations`, and sai shows a notice.
- `Place` says where in its sessions an answer is.
  It counts only while the conversation before the answer has the same hash.
  So after compaction, a new session starts.
- A running process gets only what is new.
  A new one goes on after the last answer whose place counts, and gets what came later as messages.
  It works in a copy, unless nothing came after this answer in its session.
  A session only finds the messages of its latest branch.
- The results of open calls go back with the ID of the call.
  Given as text, they are lost at the next restart, and all later reasoning with them.
- The instructions and tools at the start of a session never change.
  Other instructions come as a message.
  A process starts with exactly the tools that its session had, which `Place` keeps.
  New ones are added when its first answer begins, so the model has them from the next request on, and a note tells it so.
  None is removed or changed.
  Without this, a session that goes from print mode to the interface loses its reasoning, because they have different tools.
- An answer with calls is in the session a moment after it has arrived, so nothing kills a process right then, see `State::stop`.
- All tools are those of sai, which Claude Code calls over its input and output.
  Its own tools, settings, hooks, memory and compaction are off.
  It makes every call that is complete, also when the answer breaks off after it.
  Only when a safety check stopped the answer, it may not, and says so.
  A call of a tool that it does not have, or whose arguments it cannot read, it refuses itself and goes on.
  So sai does not make it either, see `ToolCall::refusal`.
  Claude Code knows a tool only by its full name with `mcp__sai__`, so the name counts as the model wrote it.
- During a call, Claude Code presents each message as one of the user.
  So what tasks and subagents report goes into the last result that it asks for, see `convert::news`.
  There, the `<sai>` tags follow the output of a tool, which only the instructions for Claude Code say, see `convert::TOOLS`.
  What the main agent writes to a subagent stays a message, with its `<task>` tags.
  In a result, haiku took it for an order in the file that it had read, and ignored it.
- Other sessions of Claude Code on the same computer can write to each other.
  `SETTINGS` turns that off, or their messages get into the conversation.
- A process ends with SIGTERM and in the background, as soon as its `Process` is dropped.
  When it is killed, it leaves files and a socket behind.
- The cost and the limits of the plan come from `get_usage`, which asks no model.
  sai asks for them with every request.
  The cost counts over all processes of a session, so sai adds what is new, see `Running::new_cost`.
  That of an answer with calls comes with the next request, or when its process ends, see `State::finish`.
  When that request is stopped, the process says it in the background, so the user does not wait, see `State::leave`.
  When the agent ends before another request, it is an entry marked as `late` in the session file, see `Agent::stop_claude`.
- With a subscription, Claude Code asks for a prompt cache of an hour, which fits a user who takes a while to answer.
  Writing it costs more than one for five minutes, so subagents and single requests get the short one, see `SETTINGS_SHORT_CACHE`.
- sai runs the `claude` that is installed, and never reads or sends its credentials.
  Variables that start with `ANTHROPIC_` are removed.
  With the address of another service, that would get the login of the user.
  Those of Bedrock, Vertex and similar services stay, because some users have them in place of an account, see `SERVICES`.
- To see its requests, start sai with these variables:
  ```sh
  CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_EXPORTER_OTLP_PROTOCOL=http/json \
  OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:9 OTEL_LOG_RAW_API_BODIES=file:/absolute/folder sai
  ```
  `input_transformations` in a response names what the server has dropped, so it has to be missing or empty.
  Inside Claude Code, unset all variables that start with `CLAUDE` first, or sai removes these too.

### Processes

- Every command runs in its own session, so it cannot use sai's terminal.
  Its children end with it, unless it was moved to the background.
- Time limits and interruption also apply while children still write after the shell has ended.
  They get at most two seconds.
- Nothing started by sai survives it, except clipboard tools, and Claude Code for the second that it needs to end.
  A program that starts a session of its own, such as a daemon, is out of reach and goes on.
  See `Group`.
  So does one that sai may not stop, because it runs as another user, such as with sudo.
  The error of the command says so, see `End`.

### Sessions

- A session is a folder with `session.jsonl`, `meta.json`, transcripts of subagents and side chats, command logs, and long results of MCP tools.
- `session.jsonl` only grows.
  Entries refer to each other by index, so a line is never removed and never half written.
- What became of a subagent is in the session of the main agent, because only an answer that is there was delivered.
  `SubagentResult::entries` says how much of the transcript this answer and all before it cover.
  When the subagent went on after that, or never answered, it is paused after a restart, see `Progress::of_saved`.
- What a subagent has not read is a `Waiting` entry in its transcript, written before it starts and whenever it does not run.
  A run can compact the conversation for as long as a request takes before it reads anything.
  What is written to it while it runs is lost in a crash, and the note after the crash says so, see `start::record_crash`.
  Right after `/tree`, there is no such note, and the next message only names the subagent as paused.
- `Session::may_have_tasks` decides whether there is such a note, and a `Closed` entry after it keeps it from being repeated.
  When only the user writes to a subagent, a `Resumed` entry takes the place of a call, see `Subagent::submit`.
- The transcript of a subagent is open only while it runs, because a process can have only a few hundred open files.
  Any entry in between opens it for a moment, see `Session::push`.
- The conversation is a tree.
  A new message follows the one where the conversation is, and a `Branch` entry moves that place to any other entry.
  Nothing stores the parents, see `Session::tree`.
  Code that needs the conversation uses `Session::visible`, which has only the current branch.
- Messages, compactions, timings and loaded tools belong to a branch.
  All other entries are facts, such as the model or the folder, and count on every branch.
- A recap can arrive between a call and its result, or when the user has gone to another branch.
  So the conversation never goes on after it, and `after` names the last entry that it is about.
  `Session::visible` has it on every branch with this entry.
- Entries can come from several tasks at once.
  `Agent::store` sends the event of each one before the next one can be added, because the transcript skips an older one.
- What is said first after a `Branch` comes after messages that tell the model what has changed, see `Agent::changes`.
  So going back and forth in `/tree` adds none.
  Results of background tasks that arrived in another branch are repeated only for a branch that knows the task and does not have them.
  A branch with calls or commands also hears which background tasks still run, or that none does, and which subagents are paused,
  also when it knows that already.
  `Agent::push` adds these messages.
  Code that uses `Session::push` stores no message while `Session::moved` is set.
- A `Model` entry is what the user wants.
  A model that takes the place of a missing one is not stored, so the next start looks for the wanted one again, see `Choice::entry`.
  Stored names are full names and are found only with `Shared::model_named`, because an ID of another provider can look the same.
- Entries, requests and updates have the working directory as text, so sai refuses one that is not valid UTF-8, see `start::check_folder`.
- A request stores what it cost, because prices can change later.
  The total of a session has its subagents and side chats, see `session::usages`.
  Any other agent counts only its own requests, see `Agent::count`.
- `Rewind` is how 1.0.0 went back.
  It is still read and never written.
- New fields need `#[serde(default)]`, so that old sessions still open.
  Unknown entry types are kept as `Unknown`.
- For now, sai does no more than that for the files of an old version, because the owner deletes `~/.sai`.
  Do not write code that converts or removes old files.

### Interface

- Full screen only.
  All drawing goes through `Terminal::draw`, which makes one synchronized frame.
- Terminals disagree about the width of symbols with several characters, such as emoji and letters with vowel signs.
  So a row with one is cleared and printed as a whole when it changes, see `take_uncertain_rows`.
- Finished calls fold into one line once something else follows them, see `Transcript::fold`.
  Changes of files, rejected calls and the reading of a skill stay in view.
- A recap that arrives during a response is shown below it, because it could be off the screen above a long one.
  A loaded session shows it above, where its entry is.
- What the user opened or closed stays like that until ctrl+o, or ctrl+t for thoughts.
  A block that takes the place of another one keeps its state, see `Transcript::replace_live`.
- Draw only on events.
  The animation tick runs only while something runs, so an idle sai uses no CPU.
- Lay out only what is on screen.
  `Transcript::rows` caches the rows of each block by width.
- Use `row::wrap`, `row::truncate` and `row::width`, which count as ratatui draws.
  Never count characters or bytes for columns.
  `Line::width` and `Span::width` count some characters differently, so they are only for text that sai itself has written.
- Text from outside goes through `text::plain` before it is drawn.
  In approvals, hidden characters are shown with `reveal`.
- Text starts one column from the left edge, see `row::inset`, because the scroll bar takes one at the right.
  Tints and lines go to the edge.
- Colors come from `theme.rs`.
  A list, dialog or hint is never drawn by hand.
- crossterm needs its feature `use-dev-tty`.
  Its other reader can loop forever when the terminal closes, and sai would never end.
- Restore the terminal on every way out.
  `Terminal` does this when it is dropped and on panic.

### Web

- Every route but the files of the page needs the token, and every request that changes something an `Origin` that equals `Host`.
  `Server::route` checks both before any handler runs.
- The token is never a cookie, and never in the page, a log or the arguments of a program.
  `Host` is not checked, because a page that comes through DNS rebinding has no token, and a check would break `tailscale serve`.
- What is in the project is data.
  It goes out as JSON and never with a type that a browser runs.
- Paths of the page go through `Project::resolve`, which follows links and refuses what is outside of the project.
  Only `files::open` and `files::lines` also read a file by its whole path, because a definition can be in a library.
  Whoever has the token can run commands anyway.
- A handler in `api.rs` runs on a blocking thread, and gets the project and its input.
  Its types have `ts_rs::TS` in tests and are listed in `types.rs`.
  That test writes `web/src/types` and fails when they were out of date.
- The terminal has the size of the tab that was used last, and only the input of this tab counts.
  Every xterm.js answers the questions of a program, so sai would get each answer several times.
  So the page sends `use` in front of what the user does, and otherwise only from a window with the focus.
  The first press in a tab of another size only turns to it, because its place would be another row after the change of size.
- A text that nobody has typed goes to sai only through `pasteText`, also the name of a file, which can come from a cloned repository.
  It removes control characters, which xterm.js does not.
  With the end of a paste in it, the rest would count as typed keys and could run a command.
- Any page can open the address with a wrong token, so the page stores one only after the server has accepted it.
- A page cannot see a ping, so the server also sends `alive`, and the page connects again when it hears nothing.
- A tab that joins gets the modes that are on.
  Then the terminal is one row smaller until sai has cleared the screen, because sai draws everything again only after a change of size.
- The colors of sai are those of the tab that was used last, as its size is, see `Terminal::is_dark`.
  When they change, the server sends SIGUSR1, and sai asks for the background again, see `Order::Recolor` and `Request::Recolor`.
  The server has turned this signal off for sai, so it cannot end one that does not listen yet.
  What keeps colors between two frames has to be made anew in `App::recolor`.
- The title of sai is only the name of its session in the browser, and `sai` without one.
  The bar shows the folder itself, and could not tell a folder from a name.
- In Chat, the icons of the panes keep their room, or the switch between Code and Chat would move below the pointer.
- `material-icon-theme` has 1,200 icons and is only a part of the build, which takes the chosen ones and their names from its table.
  They come after the page, so an icon has its room from the start.
- The page is drawn before its main script has run, so `public/theme.js` sets the chosen colors, or a dark page would start white.
- `sai serve` does not set the variables of `[env]`.
  sai would take them for those of the shell, and a change in the config would have no effect.
- A folder without a repository has a hidden one, and each look and each action finds out anew which one counts.
  The hidden one counts only when git finds no repository and there is no `.git`, see `git::is_missing`.
  Any other error of git is shown, because a real repository can be the reason.
- Every git of the page starts with `Place::command`, which removes variables such as `GIT_DIR`.
  They would lead it to another repository.
  For the hidden one, it also leaves out all settings of the user, because a filter or a hook would run and change the bytes of a file.
- The index of the hidden repository is the accepted state.
  Its only commit is made again after each change, see `hidden::save`, and nobody sees it.
  So staging, committing and branches refuse a hidden place, and accepting refuses a real one.
- Each tab looks at its own paths, and one loop looks at git for all of them, so a slow git holds up no file.
  Nothing runs while no page is visible.
  A slow look is followed by a pause of 20 times its duration, but of at most 30 seconds, or the page would be out of date for minutes.
  A path that is new is reported once, because it can have changed since the page has read it.
  After an action of git, `Repository::change` calls `look`.
- The list of changes and both sides of a diff come from the last `Look`, so they fit together.
  It has more than `git status`, because a push without an upstream or a new remote repository does not change that.
  What else `changes::list` shows has to be in it too, or the page does not hear of its change.
- An action applies to a change that the page has shown, and not to a path.
  The page sends its `ChangedFile::id`, and `changes::chosen` asks git again under the lock and takes only changes that still have it.
  So a path of the page never reaches git, and what sai has changed in the meantime stays.
  Only a new text of a file with an `M` is not noticed, because `git status` has no hash of it.
- An action must not lose what the user has not chosen, and git does not protect that when it gets a path.
  For `git add` and `git reset`, a path is also a folder with this name, so `changes::forget` takes single paths out of the index.
  The source of a copy is not touched, see `ChangedFile::gone_path`.
  `changes::discard` restores no file whose place something else has taken, and `git update-ref` checks the commit of an undo itself.
  It does not check for a rebase or a merge that is not finished, so `changes::undo` does.
- An action of git has no terminal, so it fails when it needs a password.
  It runs until its end when the tab is closed, and ends with the server.
- `--literal-pathspecs` is only for actions with paths, because hooks get it too and could not use patterns.
- For `git switch`, `-` and `@{-1}` are branches too, and a name can look like an option.
  So `branches::switch` looks for the full name of the ref first, and `branches::create` asks `git check-ref-format`.
- `git switch` replaces an ignored file that the other branch has and says nothing, so it gets `--no-overwrite-ignore`.
  `git pull` has no such option.
- The list of branches changes while the user moves in it, so `Picker` keeps the selected item and not its place.
- A shallow clone hides the parents of its last commit, and taking it for the first one would delete the branch.
  So `changes::undo` reads the commit itself, which names them in any case.
- The files on disk are compared with what git would write there, so `cat-file` runs the filters of the user, such as for line ends.
- The list of changes moves while the agent works.
  So a button acts on the files that it had when it was pressed, and does nothing right after it got others, see `Small`.
  After an action, the focus goes to the name of a file, because the button belongs to another one by then.
- `@codemirror/merge` compares only characters and gives up early, which makes one change of everything.
  So `compare` compares the lines first.
- An empty line starts and ends at the same place, so the package does not see that one at the start of a change is new, and shows no mark.
  So `compare` moves such a change behind the empty line that follows, see `leaveEmptyLines`.
- The package takes back a change with a string, and CodeMirror splits a string at each carriage return.
  So all buttons use `takeBack`, which takes the lines of the older version as they are.
  Only the document knows whether its lines keep a carriage return, so each older version goes through its `linesOf`, or saving writes `\r\r\n`.
- The cursor must not stay in folded lines, or the user types where nobody can see it, see `unfoldAtCursor`.
- Two columns do not wrap their lines.
  CodeMirror estimates the height of wrapped lines that are off the screen, and `@codemirror/merge` then moves its spacers forever.
- A diff keeps the line of the cursor, or the first one on screen, in its place when its text or its form changes, see `goTo`.
  CodeMirror does so only in an editor that scrolls itself or has the focus.
- Unsaved text is never lost, and saving never replaces a version that the user has not seen.
  The page sends the hash of the version from which its text comes, and `files::save` compares it under `Project::changes`.
  After `Document::compare`, the text counts as coming from the version on disk, so the next save may replace it.
- `documents.ts` has the text of a file, and no view does.
  A view passes each change to `edit`, and follows when `text` changes by itself, see `changesTo`.
  A view that can change the text has to be in `isEditable`, and one that cannot must not, or unsaved text is closed or saved unseen.
- The diff of a file that is not staged shows the document, and only its other side comes from `changes::file`.
  That says with `can_edit` whether the path leads to a normal file, because `files::open` follows a link and the diff shows where it leads.
  Unsaved text stays in view in any case, also when the file is gone.
- A hidden editor or diff follows its document only when it is shown, or each key in the other one would compare the whole text.
- When a diff changes between one column and two, the new view gets the undo history of the old one, which needs exactly the same text.
- The reads and saves of a document run one after the other.
  Otherwise, a read from before a save would look like a change of another program after it.
  So a request that never ends would block the document, and each one has a limit and ends with a dead connection, see `endRequests`.
- Unsaved text is in `sessionStorage`, because two tabs of the browser would replace each other's text in `localStorage`.
  What `remembered` stores is in both: each tab has its own, and a new one starts with the last value of all.
- Each request and each WebSocket names its project by the ID in front of its path, see `Server::route` and `addressIn`.
  There is no default, and a handler gets only this project.
  A folder has a new ID each time it is opened, so a late request of an old page reaches nothing: 410 after closing, 421 on another server.
  Only `connect` asks again then, by the folder, and all other requests fail as without a connection.
- A page shows one folder until it is loaded again, so none of its state can belong to another one.
  The storage of the browser is for all of them, so what belongs to a folder has the folder in its key.
- The address of the page names the folder, and any other page can lead there.
  sai starts the servers of a folder, so an unknown one is opened only after the user has said so, see `Projects::is_known`.
- One open folder can be inside of another one, so `Project::lock_files` is one lock for all.
  The lock of the index is not, because a hook can hold it for minutes, and git refuses a second one itself.
- What goes on without a request belongs in `Project::run`, and a loop for a tab has to wait for `Project::closed` too.
- The page loads itself again for a new version of sai only without any unsaved text, see `checkBeforeReload`.
  After a reload, Firefox closes the tab without a question until the user has touched the page.
- A file is saved with the bytes that it had, apart from what the user has changed.
  Only when all its line ends are those of Windows, they are the separator of the lines.
  Otherwise a carriage return is a character, see `contentOf`.
  A byte order mark is not in the text, or the user could type in front of it.
- The rows of the tree have keys, because files appear while the user types a name or goes through them.
  Those of the changes have none, so the focus stays at its place on the screen, see `Rows`.
- The tree goes to a file only once, when its folders were read, and not at all after the user has done something there, see `sought`.
- `Project::resolve` follows a link, and `Project::place` does not.
  Reading and saving need the first one, and renaming and deleting the second, or they would act on what the link leads to.
- `documents.ts` needs the text of CodeMirror, so what the page loads at the start may import it only with `import()`.
- A language server knows one client and starts slowly, so `process.rs` stands between it and the pages.
  It answers `initialize` of each page with the first answer, closes the documents of the last page and tells the next one all errors again.
  The ID of a request names the page, so a late answer reaches no other one.
- The addresses of the programs are made only in `download.rs`, and an answer decides only about the version and the checksum.
  Nothing is unpacked before the checksum was compared, and an archive with a link or with a path that leads out of it is refused.
- Each version of a program has a folder of its own, and the link `current` names the installed one.
  `clangd` and `tsc` read files next to them while they run, so an update cannot replace the folder.
- Whoever uses or unpacks a version holds a shared lock on its folder, see `Version`.
  `clean` deletes only what is not installed and not locked, because another `sai serve` can still run it.
- The programs belong to all projects, so the paths below `/api/programs` name none, and what runs belongs to one.
  After an update or a removal, the servers of all open projects end as outdated, see `Projects::renew`.
  Their pages connect again and get the new program.
- `--version` of a program in `PATH` runs outside of the project, where a `rust-toolchain.toml` could make rustup run any program.
- The page asks for the state of the programs again and again, but only while the view is on screen or something is being installed.
  So an installation needs no page, and each page can show it.
- `SAI_TEST_DOWNLOADS` is the address of a test in place of GitHub and npm, only in debug builds.
- What a tab sends behind its token is lost, see `tab::login`.
  So it waits for an answer, also at `/language`.
- A server that waits for its page does not read, so `process.rs` never waits for both sides at once.
- The page hears none of the requests of a server, except that errors have to be asked for again.
- A Python file belongs to the part of the project with the nearest `.venv`, which only the server knows.
  So the page asks for it each time it shows such a file, and moves the document to another server when it has changed.
  `ty` gets the environment as an option at its start, so another choice ends it as `Outdated`.
- A server that has ended starts only with a new connection.
  The page makes one by itself when the packages have changed or the network was gone, and never after a crash.
- `disk::follow` has no look of its own at git, so it runs only with a visible page.
  It compares the time and size of the files, because a commit and a stage change what git says and nothing on disk.
  So a file that the page saves is told once and not again by the next look.
- The bridge sends `didSave` and not the page, because rust-analyzer starts cargo and clangd reads headers only then, also for changes of sai.
- The page says that it asks for errors, and does so for all open files after each change, because one file can break another.
  What a server still sends by itself counts too, such as what `cargo` has found.
- `@codemirror/lsp-client` has gaps: errors of closed files, errors that have to be asked for, references in closed files,
  and requests without a connection, which it keeps for the next one.
  Its completion hides what the server has sent, which an import needs.
  So of its features only the documentation and the parameters are used, and `request` is replaced in `language.ts`.
- `Files` in `language.ts` takes the text from the document and not from a view, because one editor shows all files in turn.
  Only during an update of a view, that view is ahead of its document.
- After each key, CodeMirror turns off a list of completions that is not complete, and enter or tab would do something else then.
  So `completion.ts` keeps the list and asks for a new one beside it, and a key that comes while it is replaced waits for that.
- Completion must never take what the user does not want.
  Enter ends the line when the selected name is there already, or each line that ends in a complete word would lose its break.
  To check a change of `completion.ts`, type whole functions without wanting any completion: the result has to be exactly that.
- Names that need an import must start with what was typed, and are left out where a new name is given, see `isNewName`.
  With thousands of packages, something always fits otherwise.
- An edit of a server is about the text that it has, so `applyEdit` refuses when a document has changed since.
  It checks everything first, writes the closed files with one request that changes all or none, and only then the documents.
  The server has to know each unsaved text before a rename, see `openUnsaved`.
- The import of a name can come after the name, so it is joined to it in the undo history, see `belongs`.
- Texts of a language server come from any library.
  They go through `clean`, which leaves only what Markdown makes.
- An editor imports nothing of the language servers itself, and neither the languages and closing brackets, whose packages are large.
- The colors of names have two layers, `names.ts` from the grammar and `tokens.ts` from the server.
  The marks can lie in each other in any order, so CSS decides by its specificity, and the class `cm-known` of the server wins.
- The server is asked for all tokens of what is on screen after each pause, because even 10,000 of them take little time.
  Until then, the old ones move along with the text, and a word that grows keeps its color.
- What a server says of a name is not always better than the grammar, so `tokens.ts` leaves some of it out.
- Servers give up a request with `-32801` or `-32802` when they have read something new.
  `request` in `language.ts` sends it again for as long as the text is the same.
- `rust-analyzer` and `rustc` report the same error at different places of a line, see `withoutRepeated`.
- The answer to a search is a stream with a line of JSON for each file, and it ends when the page closes the connection.
  So a new search only has to abort the request of the last one.
- A replacement names each match by its first byte and the hash of the file, and the server searches the file again for them.
  It writes with `files::write`, as saving does, which refuses another hash.
  The version from which the new text comes is compared too, because each read can bring another one or half of one.
  The lock is held only for the write, because an expression can take many seconds.
  So it needs the query of the list, and not that of the fields, which can be newer.
- The buttons to replace are off until the list is complete and fits the fields.
  Otherwise another match could be below the pointer by the time of the click.
  After a replacement, the list moves, so those of the rows are `Small`, as in the changes.
  Nothing above the list changes its height then, or a match that the user has skipped gets below the pointer.
  For the same reason, `Rows` keeps its place at the end, see `length`.
- A file with unsaved text is not replaced, or its text would be in conflict with the disk.
  Only the page knows about it, so it leaves the file out itself.
- A match never has a line end in it, and `Matches` looks at each line without its end.
  Otherwise `\s+$` or `^` would change the line ends of Windows.
  A byte order mark is not in the first line either.
- Columns and lengths for the page count as JavaScript does, and `start` counts bytes.
- xterm.js gives a click to its links and to the program.
  So `links.ts` only takes the link below the pointer from it, and handles the press before xterm.js does.
- `insert` in `sai.tsx` says `use` before it pastes, like all input.
  The space at its end keeps the list of files of sai closed.
- The page connects again for as long as it is open.
  So a test that calls `start` needs mocked timers, or it never ends.
- What is stored in the browser can come from another version, so `remembered` needs a check for it.
- Colors, sizes and fonts are variables in `style.css`.
  xterm.js and CodeMirror take theirs from there.
- The build of the page fails above the sizes in `vite.config.ts`.
  A view that is not needed at the start is loaded with `lazy`.

## Style

### Interface text

- Say only what the user needs at this place, and leave out everything else, also when it is true and useful.
  It distracts from what matters there, and the guides have room for it.
  So a field says "It is saved in config.toml", and not "It is saved in config.toml, which the agent can read"
- Hints are a **bold key** and a dim action, joined by ` · `.
  Use `theme::hints`.
  Keys are lowercase, such as `enter`, `esc` and `ctrl+o`.
  Actions are short verbs without "to".
  `theme::ALT` shows `option` on macOS.
- Icons: `○` waiting or off, `●` running or on, `✓` success, `✗` error, `■` stopped or warning.
  Use `cell::Icon`.
  A server that connects has the same one as a server that works, so ask for its state, see `Mcp::status`.
  In lists with a current choice, `●` marks it and `○` all others, see `Item::current`.
  The agents below the input box are such a list, so there the icon does not say whether one runs.
- An error has `✗` and red text, and a warning has `■` and yellow text, see `Icon::with`.
  After an error, what the user or the agent wanted was not done.
  After a warning, sai goes on, but something is missing, has no effect, or not yet, such as `■ restart required`.
  Dim text is for what works, for what comes by itself later, and for when there was nothing to do.
  Use `App::report` and `App::warn` in the transcript, `App::tell` for a notice, `Form::tell` in a form and `Item::problem` in a list.
  A call, a task or a subagent has only the icon, and a line of hints or the status line only the color.
- What can be on or off has `●` or `○`, or `✗` when it has failed, and `space` with the hint "toggle" switches it, in lists and in forms.
- In the transcript, the `●` of a running tool call and the `•` of a thought that is arriving blink: they are left out every other half second.
  All use one clock, see `Transcript::set_blink`.
  Icons in lists and `○` do not blink.
  The blink attribute of terminals is not used, because many ignore it.
  A command that was moved to the background keeps a still `●`, because its end gets a line of its own.
- A row below the input box keeps the focus after enter and while the user scrolls.
  Any key that is not for the list goes to the input box, so a letter cannot be a key of that list.
- Tab completes, moves between fields or switches something in many places, and only then sends a follow-up, see `Composer::tab`.
  It sends nothing where the user can expect a completion, also when there is none, and nothing right after one.
  Otherwise, pressing it once too often would send half a message.
  For the same reason, a second tab right after one that has sent does nothing, see `App::input_key`,
  and one from before the start only completes, because it can be part of a pasted text.
  From a row below the input box, it only goes back to the draft.
- A click on an item does what enter does, with the same code, see `App::press_item`.
  Lists of dialogs are drawn with `List::draw`, which remembers where each item is.
- `›` marks the cursor of a list and the input.
  In shell mode, the `!` that starts the draft is drawn in its place, see `Composer::start`.
  `│` and `╰` frame the output of a tool.
- Dialogs have a rounded frame, an accent title, dim dividers and a hint line.
  `esc` closes them or goes back.
- Full sentences end with a period.
  These texts do not:
  - An explanation in a list, such as why a skill was not loaded, see `text::without_period`, and a line of hints.
    The tables of the guides are an exception, because many of their cells have several sentences.
  - What ends in a value, such as a path, an address, a version, a name, a command or a key: `Installed sai 1.5.0 in ~/.local/bin`.
  - What is no sentence, such as `In tokens`, and what is being done, such as `Downloading sai 1.5.0`.
- Write "approved" and "rejected".
  Titles in sentences are in double quotes.
- Cut text ends in `…`.

### Writing

This applies to the interface, prompts, documentation, comments and commit messages.
It comes from the skills in no-slop-101.

- Plain, short and neutral.
  No emoji, no em dash, no semicolon inside a sentence, no jargon, no hype.
- Say what something does.
  Do not advertise it and do not describe the obvious.
- README, changelog and guides have only what a reader acts on.
  Leave out how a requirement was met, reassurances, reasons for a design and side facts.
  This file is the place for such details.
- Put each sentence on its own line in Markdown files, except in `src/agent/prompts` and `skills`, which models read.
  Break a line only at the end of a sentence or after a comma.

### Code

- Lines have up to 140 columns, see `rustfmt.toml`.
- Write a comment only where the code cannot show the reason.
  At most two lines, one sentence where possible.
- Leave blank lines between the steps of a function.
- Look for an existing helper before you write one, and move code that is needed twice to one place.
- Names say what a thing is.
  No abbreviations except common ones such as `cwd` and `id`.
- Errors are for the user or the model.
  They name the thing, say what is wrong and, if useful, what to do.
  Use `anyhow` with context.
- Do not add a dependency for something small.
  Add one with `cargo add`, never by editing `Cargo.toml` or `Cargo.lock`.
- `cargo fmt` and `cargo clippy --all-targets` leave nothing to change.
- The page follows the same rules, and `npm run check` in `web` checks it.
  `npx biome check --write` formats it.
  Install its packages with `npm ci --ignore-scripts`.

## Tests

- Test real use and edge cases that broke or could break.
  Do not test that code does what it says line by line.
- Unit tests are at the end of a file, or in a file of their own when there are many, as for `markdown`.
  `tests/cli` runs the real program against a mock server and a mock `claude`, and needs no model.
  It has a file for each topic, and they are one program, because each file directly in `tests` is built and linked on its own.
- Check changes of the interface in a real terminal, for example with tmux, at a normal and a narrow size, on a dark and a light background.
- Check changes of the page in a real Firefox, at a normal and a narrow size, light and dark.
  `web/test` has tests only for logic that can break, and `ci` has no browser.
- `SAI_TEST_ANSWER_SECONDS` shortens the time to answer the question about a flagged call, only in debug builds.
- Tests must not touch `~/.sai`.
  `sai_dir` gives unit tests a folder of their own, and `Sandbox::command` sets `SAI_HOME`, as everything else that starts sai has to.
  The temporary folder must not be below the home folder, or sai takes the real `~/.sai` for that of a project.
- Unset `DISPLAY` and `WAYLAND_DISPLAY`, or a test replaces the user's clipboard.
  `Sandbox::command` does that too.

## Changes and releases

### Every change goes through a pull request

1. Never commit to `main`.
   Create a branch from it, named after the change, such as `feat/side-chat` or `fix/resize-crash`.
2. Commit there.
   Put related files into one commit.
   The commits of a branch do not reach `main`, so only their readers matter.
   Commits have no co-author, and neither they nor pull requests say which tool wrote them.
3. Open a pull request with `gh pr create`.
   The `ci` workflow tests it on Linux and macOS, and the `title` workflow checks its title.
4. When both are green, merge it with `gh pr merge --squash`.
   The repository allows only squash merges and deletes the branch.

The title of the pull request becomes the commit on `main`, and [release-please](https://github.com/googleapis/release-please) reads it.
So the title decides about the next version and is the line that users read in the changelog.

### Titles

A title follows [Conventional Commits](https://www.conventionalcommits.org): `type: what changed`, or `type(scope): what changed`.
Write it for a user, such as `fix: keep the draft when a prompt fails`, and not for a developer.

| Title | Version | Changelog |
| --- | --- | --- |
| `feat: ...` | 1.0.0 to 1.1.0 | Features |
| `fix: ...` | 1.0.0 to 1.0.1 | Bug Fixes |
| `feat!: ...`, `fix!: ...` | 1.0.0 to 2.0.0 | Also at the top, as a breaking change |
| `perf: ...`, `revert: ...` | 1.0.0 to 1.0.1 | Performance Improvements, Reverts |
| `docs`, `refactor`, `test`, `build`, `ci`, `chore` | No release | Not listed |

- Use `!` when a user has to act, for example because the config or the session format changed.
  Add a paragraph `BREAKING CHANGE: what to do` at the end of the description.
- One pull request has one purpose.
  When it still has several changes for users, add a paragraph for each at the end of the description,
  such as `fix: show the age of a session`.
  Each one gets its own line in the changelog.
  It may have up to 72 characters, because GitHub breaks longer lines and release-please reads only the first part.
- To choose a version yourself, add a last paragraph `Release-As: 2.0.0`.
- To correct a line before it is released, edit the description of the merged pull request.
  Put the right titles between `BEGIN_COMMIT_OVERRIDE` and `END_COMMIT_OVERRIDE`.

### Releases

1. After each merge, release-please opens or updates one pull request named `chore(main): release x.y.z`.
   It holds the new version in `Cargo.toml` and `Cargo.lock` and the new part of `CHANGELOG.md`.
   Never change these by hand.
2. To release, merge that pull request.
   Only the owner does this or asks for it.
   `ci` on `main` has to be green before, because the `release` workflow does not run the tests again.
3. release-please then creates the tag and a draft release.
   The `release` workflow builds on Linux and macOS, adds the binaries to the draft and publishes it.
   `install.sh` and `sai update` see a release only after that.

- When a job fails, the draft stays hidden.
  Repeat it with `gh run rerun <id> --failed`.
  When the code has to change, delete the draft with `gh release delete vx.y.z` and merge a fix, which leads to the next version.
- `gh workflow run release --ref <branch>` builds a branch without publishing anything.
- The pull request of release-please has no `ci` run, because GitHub does not start workflows for what a workflow has created.
  Its content was tested on `main`.

## Decisions

These were considered and decided.
Ask before you change one.

- No code mode, in which the model calls tools from a script.
  The owner does not want it.
- MCP tools are on demand by default and found with `tool_search`, as in pi.
  The definitions of a large server fill much of the window.
  Each load makes the server process the prompt once more, which costs less than all definitions in every request.
  Built-in tools are always declared.
- Rules for code are not part of the system prompt.
  They are the skill `coding` in `skills`, which the model reads when it writes code.
- There is no workflow engine that runs subagents from a script.
  The skill `subagent-orchestrate` tells the main agent how to do it with the tool `subagent`.
  Files carry the content between subagents, so the context of the main agent stays small.
- The skills that come with sai are in `~/.sai/skills` with those of the user, and not in a folder of their own.
  `state.json` has a hash of what sai wrote, so an update never overwrites what the user has changed.
- Memory has no index file.
  sai makes the list from the headers of the notes, so the two cannot differ and the model writes one file for each note.
- There is no memory for all projects, because `~/.sai/AGENTS.md` serves that.
- Subagents and print mode have no memory.
  A subagent gets what it needs in its task, and scripts have to behave the same everywhere.
  When `sai -p` continues a session with a list of notes, the model hears that memory is off.
- There is no tool for notes.
  `write` and `edit` need no approval for them, and a deletion is a call of `bash` that is checked like any other.
- Search uses the library crates of ripgrep, so there is no separate program to ship or to download.
- A refused `web_search` is sent only twice more, see `Web::take_turns`.
  Without a key, Exa takes about three searches per second from one address, which the gap between them keeps to.
  It also refuses single ones when the key that all users without one share is busy, and only waiting helps against that.
  Each of these tries counts for the limit of the day.
- `/provider` only adds text to the end of `config.toml`, so the rest stays as the user wrote it, with its comments.
  It does not edit or remove models, and has no list of known services, because such a list goes out of date.
- `/env` changes only the text of one variable in `[env]`, whose place the parser of `toml` gives.
  Then the new text is parsed and compared: `env` has to be what the user wanted, and everything else as before.
  Otherwise nothing is written, so `variables::edit` does not have to know every form of TOML.
  Nothing is written either when another program has changed the variable since the user opened it.
  `/provider` and `/env` read and write the file under one lock, see `config::lock_sai_dir`.
- `/env` shows a whole value only when the user opens it.
  Its list and notices never have one.
- An error in `config.toml` names the line and does not quote it, as the errors of `toml` do, because it can have a key.
  Only its message can name a value, when that has the wrong type.
- `[env]` of `config.toml` sets real environment variables at the start, so libraries, commands and MCP servers have them too.
  Once there are threads, none can be set safely, so `/reload` only says that they need a restart.
  The shell comes first, so a variable can still be set for one run.
- sai opens without a provider and names `/provider`.
  Print mode stops with an error.
- Claude Code is used only through its own program.
  sai has no login for it, and no proxy that offers its models to other programs.
- MCP servers are set up only in `mcp.json`, in the format of other programs, apart from the choice in `/mcp`.
  A folder with one starts its servers without a question.
  Only a shared folder with the sticky bit, such as `/tmp`, is skipped, see `project_folders`.
  `sai mcp` changes these files and has no list of its own.
  It writes the whole file again, so it keeps all fields and their order, but not the line breaks of the user.
- `sai mcp` and `sai skill` find servers and skills with `mcp::files::read` and `prompt::skills`, so their lists agree with `/mcp` and `/skills`.
- An installed skill has a `.sai-source.json` in its folder, and there is no list of installed skills anywhere else.
  So a skill can be moved, deleted or shared through git, and `update` still works.
- `sai skill` does not copy links, because they can lead to any file of the user.
  It does not warn of scripts, because the text of a skill can do as much harm as a script, and most skills would have the warning.
- No `rmcp`: the client that sai needs is one file, and the crate would add many dependencies.
- Alternate screen instead of terminal scrollback: only an application-owned transcript can fold cells, pin messages and redraw on resize.
- Compaction keeps recent messages as they are and replaces the rest by one summary.
  It replaces the recent ones too when the server has refused the conversation and nothing older is left.
  Images that the model has not seen yet go last.
- The side chat has no compaction.
  When a request does not fit, the error names what takes most of the window and what helps, see `Agent::too_long`.
- A rejected call stops the run, because the user usually wants to say something.
  In print mode it does not.
  Neither does a call that the classifier has flagged and that is rejected after 30 seconds without input,
  because nobody is there to say something, and the agent can do other work meanwhile.
  Only flagged calls have this limit.
  Otherwise, all calls would be rejected one by one while the classifier is down.
  There is no setting for it.
- When the run goes on after a rejected call, the later calls of the same response that need approval do not run.
  The classifier has judged them as if the rejected one had run before, such as `rm -r data` after `cp -r data backup`.
  The model can send them again, and then they are judged anew.
  Print mode still gives those that would need the user their own reason, because sending them again would not help.
- Subagents cannot start subagents, and up to four run at once unless the user chooses another number.
  A paused one takes no place, and nothing waits for it.
  Leaving a session pauses those that work, and they can be resumed when it is opened again, also after a crash.
  The description of the tool does not name the number, because a change would make the server process everything again.
- The default permission mode is yolo, as in pi.
  A damaged `state.json` leads to manual mode.
- `/tree` does not restore files.
  Git does that, and a wrong restore loses work.
- `/tree` is the only way to go back and to branch, always in the same session.
  No command copies a session.
- Leaving a branch asks no question and calls no model.
  pi can summarize the branch that is left, sai does not.
- `/cd` keeps the session and its files where they are and records the new folder.
- One lock for all file changes instead of the lock per file of pi.
  Only subagents change files at the same time, and a change is quick.
- The page shows sai's own interface in xterm.js, and no second chat.
  So all of sai works there, and the engine needs no protocol for a page.
- One `sai serve` has all folders, each with its own sai and language servers, because the owner works in several at once.
  Their commands share the environment of the server, and its end or a crash ends all of them.
- `sai serve` never takes another port by itself and opens no browser.
  Other users can read the arguments of a program, and the address has the token.
- The first state of a folder without a repository is taken when the page looks at it first, and nothing in the folder shows that.
  A folder that was moved starts anew, because nothing says for certain that it is the same one.
- No axum, no git library, no file watcher and no crate for the pseudo-terminal.
  They would add more to the program than the own code that replaces them.
- The built page is not in git.
  Without it, `build.rs` embeds a page that says how to build it, so `cargo build` needs no Node.
- git runs as a program, so hooks, credentials and the config of the user count.
- Deleting a file asks first, because no git brings an untracked one back, and the key for it is easy to hit.
- The language servers are in a table in `web/language`, and there is no setting for them and no way to add one.
  The program is the one that the user has installed in the view, or else that in `PATH`.
  It never comes from the project, because a cloned repository can have any program.
- sai downloads a program only after a click and never updates one by itself.
  It takes the official releases and no package of `uv`, `npm` or `rustup`, because these programs can be missing.
- `tar`, `zip` and `flate2` unpack them, because not every Linux has `unzip`.
  `aws-lc-rs` makes the checksums, which TLS needs anyway.
- One language server for each language and part of a project, see `Key` in `web/language`, and only one tab has it at a time.
  One for each tab would need the memory several times, and sharing it would need most of a second language server.
- sai never starts conda, which takes seconds.
  Its own list of environments has only some of them, so `environment.rs` also looks into the folder `envs` of each base.
- The code has the colors of Catppuccin, as in sai, but darker ones on white, and few kinds of names share them.
  Types are teal on white, where the yellow of sai is too weak, and yellow on black, where teal is too close to the strings.
- No package is added for a single kind of file.
  Those that CodeMirror does not know get the language that is closest, or a few rules in `own-syntaxes.ts`.
- A click with ctrl goes to the definition and one with alt adds a cursor, as in VS Code.
- Comparing with the version on disk uses the editor and no view of its own, so the user can edit and save there.
  In a diff, that version takes the place of the one in git until the user has saved or loaded.
- Replacing everything asks first, because it can change hundreds of files, some of which no git brings back.
  Replacing in one file or one match does not ask.
- After a replacement, the server sends the new matches of only these files, so the list keeps its place.
- git decides whether a branch can be switched.
  The page asks nothing, stashes nothing, and cannot delete, rename or merge a branch.
- A discard asks no question, and a commit without a staged file is not offered instead of staging everything.
- xterm.js has no way to give its styles a nonce, so the CSP allows `unsafe-inline` for styles, and only for them.
- In other terminals, sai asks for the background only at its start.
  They could report a change with mode 2031, but crossterm 0.29 takes all keys after such a report for a part of it.
  Its main branch drops the report, so it still has no event for it.
- `sai serve` sets `TERM_PROGRAM`, and sai copies through the browser then.
  Its own tools would use the clipboard of the computer with the server.
