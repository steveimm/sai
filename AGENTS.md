# Working on sai

sai is a lean, opinionated coding agent for the terminal and the browser, written in Rust.
It follows the philosophy of [pi](https://github.com/earendil-works/pi) and the look of [codex](https://github.com/openai/codex).
This file holds the rules and the reasons behind the structure.
Read it before you change anything.

## Principles

- **Few features, each finished.**
  Add only what the user of this repository asks for.
  No plugins, themes, telemetry or settings for taste.
  The one exception is the choice between light and dark in the browser.
- **Any OpenAI-compatible endpoint.**
  Never require a feature that only one server has.
  What a server may lack has a fallback.
  The processes and protocols of Claude Code and Codex stay in `src/llm/claude` and `src/llm/codex`.
- **The prompt prefix is stable.**
  A request repeats the previous one and adds to its end.
  This keeps the KV cache of local servers valid.
- **Nothing is lost.**
  What the user typed returns to the input box when it was not sent.
  What the agent did is in the session file.
  Only the form of `/env` drops what was typed after `esc`, because it can be a key.
  That of `/provider` keeps it, and drops it when the config says something else about the model or its provider since then.
  Changes of a model that were kept are named when its form opens again, and `esc` drops them then.
  `enter` does nothing until another key was pressed, or a double press would save them unread.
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
src/config_text.rs     changes values and entries in the text of config.toml, and checks that all else stays
src/setup.rs           what /provider does: finds the server, and adds, changes and removes models in config.toml
src/variables.rs       what /env does: changes one variable in config.toml
src/session.rs         session files
src/docs.rs            puts the guides of docs/ into ~/.sai/docs and the skills of skills/ into ~/.sai/skills
src/files.rs           private folders and files, and safe ways to read and replace a file
src/find.rs            lists the files of a folder without the ignored ones, and finds them by name
src/http.rs            HTTP client and event streams, for models, MCP servers and web pages
src/diff.rs            compares two texts by line
src/colors.rs          the background color of the terminal, and the logo in colors that fit it
src/browser.rs         the colors, pasted images, session details and the places for text that sai and sai serve exchange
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
src/llm/limits.rs      the latest limits of a plan, shared with the interface
src/llm/message.rs     conversation types and their conversion to Chat Completions messages
src/llm/claude/mod.rs  Claude Code as a provider: which of its sessions goes on and what it still has to get
src/llm/claude/process.rs  a running `claude`, its options and its protocol
src/llm/claude/convert.rs  messages, tools and instructions in the format of Claude
src/llm/claude/reply.rs    reads an answer from its events
src/llm/claude/limits.rs   how much of the limits of the plan is used up
src/llm/codex/mod.rs      Codex as a provider: models, answers and the call that waits for a result
src/llm/codex/process.rs  the app server of Codex and its messages
src/llm/codex/convert.rs  tools, messages and results in the format of Codex
src/llm/codex/limits.rs   the limits that Codex reports for each window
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
src/tui/click.rs       clicks on hints, and double and triple clicks in the transcript and input box
src/tui/panel.rs       the column on the right with the side chat or the pinned message
src/tui/dialog.rs      dialog frame, list, pager, approval question
src/tui/form.rs        fields to fill in
src/tui/provider.rs    the list and the form of /provider
src/tui/variables.rs   the list and the form of /env
src/tui/scrollbar.rs   scroll bar of the transcript and the pager
src/tui/composer.rs    input box, draft.rs has its text and images, complete.rs its popup
src/tui/history.rs     what the user typed, for later sessions
src/tui/editor.rs      edits a text in $EDITOR
src/tui/markdown/      markdown, with styles.rs for its colors, links.rs for bare addresses, table.rs for tables and stream.rs for unfinished text
src/tui/diff.rs, highlight.rs, row.rs, theme.rs, terminal.rs, clipboard.rs

src/web/mod.rs         sai serve
src/web/server.rs      connections, the login and the rules of security
src/web/page.rs        the files of the page, which build.rs embeds
src/web/api.rs         the requests of the page and their handlers
src/web/agents.rs      all running agents, their terminals and the tabs attached to them
src/web/projects.rs    all open projects: opens, lists and closes them
src/web/project.rs     one project: its folder, its paths and what runs for it
src/web/tab.rs         the WebSocket of one tab and its messages
src/web/journal.rs     what happens, for the terminal in which the server was started
src/web/work.rs        runs what waits for a drive outside of the threads of tokio
src/web/types.rs       writes the types of the page, and the width of each character
src/web/terminal/mod.rs   the terminals of a project with a shell, and the connection of a tab to one
src/web/terminal/pane.rs  sai or a shell in a terminal that all tabs share, with modes.rs for what a later tab has to hear
src/web/terminal/pty.rs   opens a pseudo-terminal, and reads and writes it
src/web/git/mod.rs       runs git, and its state for all tabs
src/web/git/hidden.rs    the repository below ~/.sai for a folder that has none
src/web/git/changes.rs   lists, compares, stages and discards changes
src/web/git/blame.rs     finds the commit that has changed each line of a file last
src/web/git/commits.rs   lists commits and their files, commits, and takes the latest one back
src/web/git/remote.rs    pushes, pulls, and does both
src/web/git/branches.rs  lists, switches and creates branches
src/web/git/trash.rs     moves files and folders to the trash of the system, also for an upload
src/web/files/mod.rs       lists, reads, saves, creates, renames and deletes files
src/web/files/search.rs    searches in all files, and replaces what the page has shown
src/web/files/patterns.rs  which files a search includes and excludes
src/web/files/names.rs     finds a file by a part of its name, by a path that is typed, or by one in the output of sai
src/web/files/watch.rs     tells a tab what has changed on disk
src/web/files/download.rs  sends a file, or several and folders as a zip file, to the computer with the browser
src/web/files/upload.rs    takes files and folders from there
src/web/files/merge.rs     brings files and folders to their place, for an upload and a move
src/web/language/mod.rs          the language servers that sai knows, and the connection of a tab to one
src/web/language/process.rs      a running language server, which stays while its pages come and go
src/web/language/programs.rs     finds, installs, updates and removes their programs, and what the view shows of them
src/web/language/download.rs     where each program comes from, its checksum and its archive
src/web/language/disk.rs         tells the language servers what has changed on disk
src/web/language/environment.rs  finds the Python environments, and which one counts for a part of a project

web/file-icons.ts      the chosen icons, read from their package during the build
web/src/main.tsx       starts the page
web/src/server.ts      token, requests, the WebSocket and what has changed on disk
web/src/paths.ts       the parts of a path
web/src/remembered.ts  signals that survive a reload, with a check of what was stored
web/src/size.ts        a size in bytes as a text
web/src/style.css      colors, sizes and what all views share
web/src/types/         written by src/web/types.rs

web/src/page/          the frame around the views, and where the user is in it
  layout.tsx           the strip and the panes
  bar.tsx              the bar at the top, with bar.css, which also has the pane at the bottom
  border.tsx           the line between two panes or two groups, which changes their size
  middle.tsx           the groups, the terminals and the line at the bottom
  groups.tsx           the place of each group in the middle, and the borders between them
  group.tsx            one group: its tabs and the view of the selected one, with path.tsx for its path
  bottom.tsx           the shell tabs in Terminal and the pane with shells and lists in Code
  line.tsx             the line at the bottom, with the branch and the state of a language server
  grid.ts              which groups the middle can have, what becomes of them when a tab is closed, and the check of what was stored
  tabs.ts              the open tabs of all groups, and the focused group, with tab-bar.tsx for each row of tabs
  tab-menu.ts          the menu of a right click on a tab
  close-dialog.tsx     asks about unsaved text before its last tab is closed
  drag.ts              follows the pointer with a file or a tab, with drop.ts for where it may go in the groups and what it changes there
  panes.ts             mode, view, and which panes are open and how large
  folders.tsx          the list of folders, to open and close them
  agents.tsx           the list of agents, to start, attach and stop them
  login.tsx            asks for the token when it is out of date
  keys.ts              every shortcut of the page, and shortcuts.tsx has the list of these and all others for the user, with words.ts to filter it
  jumps.ts             the places before each jump, to go back to them
  focus.ts             when a view may take the focus, and where a lost one goes
  theme.ts             light or dark, with public/theme.js for the first moment
  phone.ts             whether the page is on a phone, and how much of it the keyboard leaves free, with phone.css for its look

web/src/parts/         what several views are made of
  button.tsx           a button that is only an icon
  small.tsx            such a button in a list that moves, which acts only on what the user has seen, see press.ts
  rows.tsx             a long list of which only the rows on screen exist, with found.tsx for names and matches in it
  sticky.ts            which folders of a tree stay at the top of such a list
  picker.tsx           a list with a field, over the page
  fields.tsx           the fields and switches of a search, in the project or in one file
  menu.ts              opens and closes the menu of a right click, with menu.tsx for its look and copy.ts for the entries that copy a path
  dialog.tsx           a question
  problem.tsx          says why something was not done, with attempt.ts for actions that can fail
  icons.ts             which icon a file has, with file-icon.tsx to show it
  kept.tsx             a view that stays while it is hidden

web/src/editor/        texts on screen
  editor.tsx           the view of a file, with notices.tsx for what is said about it, such as a conflict
  diff.tsx             the view of a change, with columns.tsx for its editors and compare.ts, which finds what differs
  aligned-lines.ts     keeps the lines of both columns next to each other
  marks-in-lines.ts    marks what has changed in a line, but not a line that is new or gone as a whole
  committed.ts         the version of a file in the latest commit, and what differs from it now
  blame.ts             says behind the line with the cursor which commit has changed it last
  changed-lines.ts     marks the changed lines next to their numbers and on the scroll bar
  scroll-bar.ts        the scroll bar of the editor and of a diff
  scroll-marks.ts      shows on it where the changes, the matches and the errors are
  documents.ts         the open files: their text, saving and conflicts
  moves.ts             renames and moves files, and their tabs and texts with them
  places.ts            the cursor, the scroll position and the history of each tab with a file
  steps.ts             which changes undo takes back together, also in another view of the same file
  unsaved.ts           which files have unsaved text, and its copy in the browser
  wrapping.ts          whether long lines are wrapped
  large.ts             the large files that the user has asked for, with question.tsx and question.css, which ask
  codemirror.ts        colors and extensions of every view with code
  syntaxes.ts          the language of a file by its name, with own-syntaxes.ts for those that CodeMirror does not have
  name-colors.ts       colors names by the code around them, and has the kinds that tokens.ts takes from a language server
  find.tsx             searches in one file, with find-actions.tsx for the buttons
  occurrences.ts       adds the next match to the selection, with switches.tsx for the options of ctrl+d
  code-menu.ts         the menu of a right click in the code
  mention.ts           names the selected lines in the input of sai

web/src/media/         pictures, videos, sounds and PDFs
  media.ts             which files these are, by their ending
  media-view.tsx       the view of one, or of both sides of its change, with media.css
  text-switch.tsx      switches between a drawing and its text

web/src/language/      what the language servers do
  language.ts          the connection to one, its state and the documents that it has open
  languages.ts         which one knows a file, and to which part of the project it belongs
  features.ts          all that one adds to a view, which is loaded with its first file
  errors.ts, completion.ts, symbols.ts  what it finds, completes, and where names are defined and used
  edits.ts             applies the changes that it proposes, for rename.ts, fixes.ts and an import
  tokens.ts            colors names by what they stand for
  documentation.ts     cleans and colors its texts
  note.ts, tooltips.ts  a short text in the code, and the look of everything above it
  below.tsx            what one shows in the line at the bottom, and its list in the pane there
  environments.tsx     chooses the Python environment
  servers.tsx          the view on the left, with programs.ts for what is installed and runs

web/src/files/         finding files
  files.tsx            the view on the left
  tree.ts              the rows of a tree, from what the server lists or from the paths of some files,
                       with tree-row.tsx for their look and tree-keys.ts for their keys
  around.tsx           the list behind each part of the path above the text
  locate.ts            the one path of the page for a file that is about to be opened
  names.tsx            opens a file by its name or its path
  search.tsx           the view of the search in all files
  selection.ts         the rows that are selected together
  target.ts            the folder that gets what is dragged over the tree, from the system or from the tree itself
  questions.tsx        asks before files are deleted or replaced
  upload.tsx           uploads what the user chooses or drops on the tree, with items.ts for what is in a drop or a chosen folder

web/src/git/           changes and commits
  changes.tsx          the view on the left, with commits.tsx for the commits below the changes and their files
  next.ts              what the one button for commits and the remote repository does next, with remote.ts for what runs
  exchange.tsx         the button for a remote repository beside the branch in the status line
  branches.tsx         switches to a branch
  changed.ts           the changes from the server, for the view on the left and the tree of files
  marks.ts             the letters and colors of changes, for files and the folders around them, with letter.tsx to show one

web/src/terminal/      sai and the shells
  sai.tsx              the pane of sai, with paste.ts for what is pasted there
  links.ts             the paths in the output of sai that open a file
  shell.tsx            a terminal with a shell
  terminal.ts          what this one and the pane of sai have in common, with widths.ts for the columns of each character
  touch.ts             makes clicks of taps, and turns of the wheel of swipes, loaded only with a touch screen
  key-row.tsx          the keys that the keyboard of a phone does not have, below sai and a shell, with extra-keys.ts for what they send
  terminals.ts         the selected terminal of each folder, and what starts and closes a shell
```

### Where code belongs

- `src` has the ways to start sai, the files on disk and helpers that several folders use.
  Everything else is in the folder of its topic, whose main file is `mod.rs`.
  `src/web` and `web/src` are built in the same way, and a topic that both have has the same name.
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
  An event can be read much later, so `Event::RunStarted` brings the time and the token count of the start.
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
  The system prompt says that it is not from the user.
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

### Codex

- sai starts `codex app-server` and leaves the login to it.
  Before it sends the conversation, it checks that the new thread has only the tools of sai.
- Codex waits for the result of a tool call and keeps the reasoning of the turn.
  A result goes back to this process only when the conversation, the model and the tools still agree, see `codex::start`.
  Otherwise a fresh thread gets the visible history, as it does at the start of a run.
- Codex reserves `mcp__`, so a tool with this prefix has `sai__` in its place only in Codex.
  The limit on the size of a tool result in Codex is higher than that of sai, so Codex does not cut it again.
- Codex can ask for the calls of one response in any order.
  The raw response events give their order and say when all calls are known, so sai reviews them together.
  The token count comes with the end of the response, because the one that arrives after a tool result is for the previous response.
- `account/rateLimits/read` asks for the limits of the plan without asking a model.
  An update can name just one limit, so the others stay until they reset.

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
  File changes, rejected calls, skill reads and calls that read, search or change memory stay in view.
- A recap that arrives during a response is shown below it, because it could be off the screen above a long one.
  A loaded session shows it above, where its entry is.
- What the user opened or closed stays like that until ctrl+o, or ctrl+t for thoughts.
  A block that takes the place of another one keeps its state, see `Transcript::replace_live`.
- The rows about the conversation, such as "back to the end" and the queue, take nothing from the panel next to it.
  Otherwise its text would move with the conversation.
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

#### Security and projects

- Every route but the files of the page needs the token, and every request that changes something an `Origin` that equals `Host`.
  `Server::route` checks both before any handler runs.
  Only the address of a download has a ticket in place of the token, see "Download and upload".
- The token is never a cookie, and never in the page, a log or the arguments of a program.
  `Host` is not checked, because a page that comes through DNS rebinding has no token, and a check would break `tailscale serve`.
- Any page can open the address of sai with a wrong token or a folder of its choice.
  So the page stores a token only after the server has accepted it, and opens an unknown folder only after a question.
- What is in the project is data.
  It goes out as JSON or as `application/octet-stream`, and never with a type that a browser runs.
  Texts of a language server go through `clean`.
- The page loads the bytes of a picture with the token and makes a `blob:` of them, so no address works without it.
  An SVG is only shown in `<img>`, where its scripts never run, and from a `data:` address.
  The user can open the address of a picture in a tab, where the scripts of an SVG run, and those of a `blob:` could read the token.
  A PDF is only shown in a `blob:` frame, where the viewer of Firefox has an origin of its own, `resource://pdf.js`.
  So its scripts cannot reach the page or its storage, and bytes that are HTML never run, but a click on a link can replace the page.
- A relative path of the page goes through `Project::resolve`, which follows links and refuses what is outside of the project.
  Renaming and deleting use `Project::place`, which does not follow them, or they would act on what the link leads to.
- A whole path is that of a file outside, which only the user opens: with **ctrl+p**, a click on a path, or a definition.
  Whoever has the token can run commands in a terminal, so this gives no new power, but no address and nothing in a project may open one.
  Reading, listing, following and saving one file take both through `Project::reach`, and all else refuses a whole path.
- A file with two paths would have two documents, each with unsaved text of its own.
  So `Project::path_of` gives each one its path for the page: that in the project, or else the real one.
  The lists ask for it before they open a whole path, see `locate.ts`.
  A definition does not, because the language server knows a package that is linked into the environment only by the path of the link.
  A link in the project that leads out keeps its name and is refused, because a cloned repository can have one with a harmless name.
- A drive outside can hang, and the browser has only a few connections, which saving needs too.
  So `send` gives up a request for a name or a list outside, see `isAnywhere`, and `latestOnly` ends the one before.
  Reading a file has only its usual limit, because a slow drive can need longer.
  The server follows the files outside in a loop of its own, see `follow_paths`.
- A folder outside is listed without a look into its folders, because one can be a drive that hangs, or one for which macOS asks the user.
- A cloned repository can have a link to `/dev/zero` or to a file of `/proc` anywhere, which has no end.
  So every file of the project is read with a limit, as in `files::read` and `read_text`, and `walker` looks at the files with rules first.
  A short rule can need 1,000 times its size in memory, so `cost_of` counts wildcards, from the top down to each folder.
  Whoever uses `walker` for a search has to name what is in its `LeftOut`, or the agent takes a folder for searched.
- Each request and each WebSocket names its project by the ID in front of its path, and a handler gets only this project.
  A folder has a new ID each time it is opened, so a late request of an old page reaches nothing: 410 after closing, 421 on another server.
  428 asks the user about a folder that sai does not know, and 403 is always an error.
- A page shows one folder until it is loaded again, so none of its state can belong to another one.
  The storage of the browser is for all of them, so what belongs to a folder has the folder in its key.
- What goes on without a request belongs in `Project::run`, and a loop for a tab has to wait for `Project::closed` too.
- The drive of a folder can hang, and one thread of tokio that waits for it stops all other folders.
  So everything that touches the disk of a project goes through `work::on_disk`, and never holds a lock that another folder needs.
  To start a program there counts too, because it starts only after it is in its folder. git goes there itself with `-C`.
- One open folder can be inside of another one, so `Project::lock_files` counts for both, and for no other folder.
  A file outside is held alone, see `Project::lock_file`.
  The lock of the index is not, because a hook can hold it for minutes, so two folders in one repository can get the error of git.
- A type that the page uses too has `ts_rs::TS` in tests and is listed in `types.rs`.
  That test writes `web/src/types` and fails when they were out of date, so run it twice.
- What a tab sends behind its token is lost, so it waits for an answer first, also at `/language`.
- `sai serve` does not set the variables of `[env]`.
  sai would take them for those of the shell, and a change in the config would have no effect.

#### sai and the terminals

- Code and Terminal share the same terminals of a folder.
  A switch between them keeps the shell and its xterm.js instance, so it keeps the scrollback too.
  The pane in Code keeps its height and whether the user had opened it.
- The terminal has the size and the colors of the tab that was used last, and only the input of this tab counts.
  Every xterm.js answers the questions of a program, so a shell would get each answer several times.
- `pane.rs` runs both sai and a shell.
  sai draws everything again for a tab that joins, and a shell does not, so the end of its output stays, see `Past`.
- The project of a tab and the agent it shows are independent.
  The tab remembers the agent ID in `sessionStorage`, so opening another folder there keeps even an unused agent.
  A new tab from the folder picker starts without this ID and gets a new agent.
  An ID that no longer exists leaves the tab without an agent.
- The ID of an agent lasts for the process, also across `/new` and `/resume`.
  Its working directory is the one that sai reports, so a file from the editor can need its whole path, see `addToSai`.
- No program waits for a slow page, which misses some of the output then and gets the end of it again.
- `Project::running` tracks shells and `Agents::running` tracks agents.
  The end of the server waits for both, also for folders that were closed and agents without tabs.
- The output of a program can be anything, such as a file from a cloned repository.
  So the work and the memory for it in `modes.rs` have a limit for each byte.
- xterm.js has to count the columns of each character as sai does, or letters stay behind a wide one, see `widths.ts`.
  The table comes from the crate that ratatui uses, because the addons of xterm.js differ from it for thousands of characters.
- xterm.js gives its own element the class `terminal`, so no other element may have it.
- sai never asks the page for anything, because a late answer would be read as keys.
  The colors and pasted images come through a socket, see `browser.rs`.
  The name and folder of the session and the places for text go back the same way, because a command can write any title to the terminal.
  What keeps colors between two frames has to be made anew in `App::hear`.
- An image that is pasted goes through the same WebSocket as the keys, in small parts, and never with a request.
  Only so an `enter` behind it can neither send the message without it nor answer a question that has opened meanwhile.
  The server sends it through the socket and writes ctrl+v into the terminal, so sai does what it does in any other terminal.
  The two arrive in any order, see `App::paste_from_page`.
- `bufferedAmount` of a WebSocket does not count what waits in the system or in a tunnel, so the server says when an image has arrived.
- A text that nobody has typed goes to sai only through `pasteText`, also the name of a file, which can come from a cloned repository.
- A click goes to the links of xterm.js and to the program.
  So `links.ts` only takes the link below the pointer from it, and handles the press before xterm.js does.

#### On a phone

- `isPhone` is the only place that decides about it, for the page and as the class `phone` for the styles.
  It asks for a finger as the main pointer, so a narrow window on a computer stays as it is.
  A phone has a mode of its own, see `setMode`, so the one of a wide page is never changed there.
- The key row has no enter, because a question can appear right before the finger.
  `ctrl` counts for the next key of the row or the keyboard, and not for the answers of xterm.js, which come the same way, see `createCtrl`.
- `touch.ts` sends nothing before the finger lifts, because only then is it certain that it was no swipe.
  The browser would add a click of its own after that, so `touchend` is always prevented.
- `pointerdown` takes the size of the terminal over, so whether a tap counts is decided when it starts.
  Until the finger lifts, the terminal can have its new size, and the tap would hit what the user has not seen there.
- The focus opens the keyboard, which covers half of the screen, so sai gets it only from a tap where the user can type,
  and a shell from any tap in it.
  Nothing else gives it to them: not a view that opens, see `keepFocus` and `focus` in `terminal.ts`, and not a dialog that closes, see `leaveField`.
  Only sai knows where the user can type, so it reports all these places after a frame that has changed them, see `App::typing_areas`.
  Whatever takes text in sai has to be in there, or nobody can fill it on a phone.
  The server keeps them in `Terminal`, because a tab that joins later gets no report.
  The page never looks for them in the text on the screen, where a file or an answer could look the same.
- Any other tap, also one on the key row, leaves the keyboard as it is, so it never moves the focus.
  A browser can open the keyboard with every touch while its field has the focus, so the focus goes when the keyboard is closed, see `followScreen`.
- The keyboard of a phone covers the page without a `resize`, so the height comes from `visualViewport`, see `followScreen`.

#### Changes and git

- Every git of the page starts with `Place::command`.
  It removes variables that lead to another repository, and for a hidden one also the settings of the user, whose filters and hooks would run.
- A folder without a repository has a hidden one, whose index is the accepted state.
  Each look and each action finds out anew which one counts, and the hidden one does so only when there is certainly no other.
  Staging, committing and branches refuse a hidden place, and accepting refuses a real one.
- One loop looks at git for all tabs, and nothing runs while no page is visible.
  The list of changes and both sides of a diff come from the last `Look`, so they fit together.
  What `changes::list` shows has to be in it, or the page does not hear of its change.
- An action applies to a change that the page has shown, and not to a path.
  The page sends its `ChangedFile::id`, and `changes::chosen` takes only changes that still have it.
  So what sai has changed in the meantime stays.
- An action must not lose what the user has not chosen, and git does not protect that.
  For it, a path is also a folder with this name, `switch` replaces ignored files, and a `.gitignore` that sai has changed counts at once.
  So a discard moves what git does not have to the trash, see `trash::send`, and a pull looks first, see `remote::ignored_in_the_way`.
- An action of git has no terminal, so it fails when it needs a password.
  It goes on when the tab or the project is closed, and stops when the server ends, see `git::end`.
  So a git that writes always runs through `git::run`, and `read` is for all others.
- With a long history, a blame takes seconds, so git is asked once for each file and commit, and always about the whole file.
  The answer is about the version in the commit, and the page finds the lines that are different now, also in unsaved text, see `committed.ts`.
  It is drawn in a layer at the end of its line, because nothing in the text may move for it, and an empty line would put it into the next row.
- A list moves while the agent works.
  So a button in it is a `Small`, which acts on what it had when it was pressed, and does nothing right after it got something else.
  The one button for commits and the remote repository is like that too, see `createPress`, or a double click would commit and push.

#### Files, editor and diff

- Unsaved text is never lost, and saving never replaces a version that the user has not seen.
  The page sends the hash of the version from which its text comes, and the server compares it under the lock.
- `documents.ts` has the text of a file, and no view does.
  A view passes each change to `edit`, and follows when `text` changes by itself.
  A view that can change the text has to be in `isEditable`, and one that cannot must not, or unsaved text is closed or saved unseen.
- What has no group of its own means the focused one, such as `selectedTab` and `openTab`, and `tabs` has those of all groups.
  The focused group has to be the one with the keys, or a shortcut acts on another file than the one in which the user types.
  So only the focus in a group or `focusTab` changes it, and a click on a button turns to its group first, see `turnTo` in `group.tsx`.
- `target` and `step` name their group, and each view leaves those of the others alone.
  A view that had to wait takes the focus only from its own group, see `textIn`.
- What belongs to a tab is found with its object, such as its cursor, so no object is in two groups and a move keeps it.
  An editor stores its place before it tells the document about a key, or it would go back to the older one.
- Two views of one file have equal texts in different objects, so they are compared with `eq`.
  The language server counts the view in the focused group, see `getView`.
  What is typed in one of them is a step for undo in the other one too, see `stepOf`.
- An answer that comes late must not take the keys from another group, whose text and cursor say nothing about that, see `waitIn`.
- An element that moves in the page forgets its scroll position.
  So the groups stay in the order in which they were made, and a style puts them in their place.
- A drag takes the path or the tab from the moment of the press, because the rows of the tree move.
  While it goes on, an element lies over the page, and stays until after the release, or that would be a click on what was pressed.
- The reads and saves of a document run one after the other, so one that never ends would block it.
  Each request has a limit and ends with a dead connection, see `endRequests`.
- With wrapped lines, the two columns of a diff are aligned with estimates of what is off the screen, see `borders`.
  In columns of different widths, a line has more rows on one side, and the package knows nothing of that, see `alignLines`.
  Only there, each line has a block, because a key costs twice as much with them, see `borders`.
  To check a change of this, scroll through a diff with thousands of long lines, also with another share of the columns:
  afterwards, both sides are aligned and nothing is drawn any more, and a line on screen has moved only as far as the user has scrolled.
- The editor and a diff have a scroll bar of their own, because Firefox lets a page choose only between two widths,
  and the one of macOS is above the text and hides itself.
  The one of the browser is still below it in the editor, or the horizontal one would be hidden too.
- A mark on the scroll bar is where scrolling brings its line into view, so it comes from the heights that CodeMirror knows.
  These get better while the user scrolls, so a mark can move a little.
  `draw` goes from mark to mark and never through all matches, and the search for them runs in small steps, see `ScrollMarks`.
- What else has marks there, such as the errors, says so with `marked`, because the editor loads nothing of the language servers.
  In a diff, red and green marks for the changes stay on the left, and errors and warnings of the new text on the right.
- The selection is drawn behind the text, so a background in the text hides it.
  That of a changed line lies below the selection, and all others in the text let it through, such as `--added-text`.
  To check a color, select it, search for it and look at it on a normal, a new and a deleted line, light and dark.
- A file is saved with the bytes that it had, apart from what the user has changed, see `contentOf`.
  Text from another version goes through `linesOf` and is put in with `takeBack`, or saving writes `\r\r\n`.
- Files come and go while the user is in the tree, and a key there is only ever for the file that was selected.
  So its rows have keys, and when one is gone, also because it now shares its row, the list has the focus and no other file.
  Those of the changes have no keys, so the focus stays at its place on the screen, see `Rows`.
- The folders at the top of the tree are copies of their rows, which lie over the list and never have the focus or a field.
  What scrolls to a row or looks for the first one on the screen has to leave room for them, see `reveal` and `stickyEnd`.
- A page without an encrypted connection has no `navigator.clipboard`, so what a click copies goes through `parts/copy.ts`.

#### Download and upload

- The browser saves a large file without keeping it in its memory only when it follows an address itself, and a link cannot send the token.
  So the page asks for an address with a ticket, which has as many random bits as the token, reads one path, and works once and for a minute.
  It is never written to the journal.
- The browser does not say why a download has failed.
  So `download::prepare` finds all errors before, and names what cannot be read and is missing in the zip file.
- A zip file is written while it is sent, so nobody knows its size.
  After an error, the connection has to break off, or the file would look complete.
  `ZipWriter` writes the end of the archive even when it is dropped, see `Output::is_over`.
- `walk` follows no link, and a link goes into the zip file as a link.
  So nothing outside of the project gets in, and a circle of links ends.
- A connection without a login ends after 30 seconds, so one with a download counts as logged in.
- An upload is one request with all files, so the server keeps nothing between two requests.
  The files are written to a folder `.sai-upload-…` in the target first, because only a move on the same drive happens at once.
  Only when all is there, `merge.rs` brings them to their place, so a tab that is closed leaves nothing behind.
- A kill or the end of the server can leave this folder, because deleting many files takes longer than the server waits.
  So the tree shows it like any ignored folder, and nothing deletes it by itself, because another server can be using it.
- The names come from another computer, so `check` refuses every part of a path that is no name.
  Whoever adds a path to an upload has to check it there.
- After an error, the server reads the rest of an upload, or the browser would show a lost connection in place of the error.
  So `existing` finds what it can before anything is sent, such as a folder that takes no files.
- `fetch` does not tell how much it has sent, so `upload.tsx` uses `XMLHttpRequest`.
  The body is a `Blob` of the files, which the browser reads from the disk while it sends them.
- No browser has a dialog for files and folders together, so the menu has an entry for each.
- To check a change of this, drop a folder with more than 100 files from another program, because `readEntries` gives only 100 at once.

#### Moving and replacing

- An upload and a move both make a `Plan` first, and nothing changes before the user has allowed all that it replaces.
  A file that appears after the question stays, because nobody was asked about it.
- A file is replaced in three steps, see `Step::replace`: the new one gets a name `.sai-move-…` beside the old one,
  the old one goes to the trash, and the new one takes its place.
  A move can fail for many reasons that no plan foresees, such as a read-only folder, and all of them show in the first step.
  It is one file after the other, and the end of the server waits for the one that is under way, see `merge::end`.
  So only a crash or a kill can leave a new file under the name `.sai-move-…`, and its old one is still in its place or in the trash.
- A move can have thousands of rows, so nothing in it may search all rows, or change the open folders, for each path.
- Folders are merged, and a link to a folder counts as a file, so nothing is written to where it leads.
  A file never replaces a folder, because all that is in it would go too.
- A save that arrives after a move would create the file at its old path again, and the moved one would have the old text.
  So `whileStill` lets no document in `from` or `to` read or save until the move is done, also for F2.
- The server answers a move with each file and folder that has really moved, and only those take their tabs along.
- A file with unsaved text is not replaced, see `mayReplace`.
  Its question is outside of the view with the files, because a dialog in a hidden view blocks the page and nobody sees it.
- An action is about all selected rows only when it starts at one of them, as in VS Code, see `actingOn`.
  A selected row that is not on screen any more does not count.
- A press moves the focus before its click comes, so `createSelection` keeps the row that had it before.
- A drop in the tree goes where the mark was seen last, and is not looked up again at the release, because the rows can have moved.
- What is dropped beside the tree belongs to the browser and the editor, which inserts a file into an open text.

#### Search

- A replacement names each match by its first byte and the hash of the file, and needs the query of the list, not that of the fields.
  The server searches the file again for them and writes with `files::write`, which refuses another hash.
- Only the page knows about unsaved text, so it leaves such a file out of a replacement itself.
- A file above `MAX_UNASKED` is answered with 428 until the user wants it, and is read again only when he loads it, see `large.ts`.
  Above `MAX_OPEN`, Firefox stands still for seconds and a save does not arrive.
  Above `MAX_SERVED`, each key would wait for the language server.
- A large text is never written to the storage of the browser, because each try would hold up the keys, see `MAX_DRAFT`.
- The buttons to replace are off until the list is complete and fits the fields.
  Nothing above the list changes its height after a replacement, or another match gets below the pointer.
- The patterns for files mean what they mean in VS Code, and not in a `.gitignore`: `apps/one` counts in every folder.
  A pattern with a place, such as `./apps`, keeps the walker out of all other folders, see `Pattern::folders`.
- `Matches` looks at each line without its end, or `\s+$` would change the line ends of Windows.
- Columns and lengths for the page count as JavaScript does, and `start` counts bytes.

#### Language servers

- A language server knows one client and starts slowly, so `process.rs` stands between it and the pages.
  It answers `initialize` of each page with the first answer, closes the documents of the last page and tells the next one all errors again.
  A server that waits for its page does not read, so it never waits for both sides at once.
- The addresses of the programs are made only in `download.rs`, and an answer decides only about the version and the checksum.
  Nothing is unpacked before the checksum was compared, and an archive with a link or with a path that leads out of it is refused.
- The programs belong to all projects, so the paths below `/api/programs` name none, and what runs belongs to one.
  After an update or a removal, the servers of all open projects end as outdated, see `Projects::renew`.
- A server that has ended starts only with a new connection.
  The page makes one by itself when the server was outdated or the network was gone, and never after a crash.
  A tab that only gets the focus says so, because it must not start what the user has stopped in another one, see `Joining`.
- A Python file belongs to the part of the project with the nearest `.venv`, which only the server knows.
  So the page asks for it each time it shows such a file, and moves the document to another server when it has changed.
- What writes a file for the page adds it to `Languages::written`, so the servers hear of it at once and only one time.
  All other changes come from the looks at git, see `disk::follow`.
- The servers hear only of created and deleted files, see `CREATED`, and of one saved file, also when it is gone.
  They hear of a new folder too, or `ty` never finds the package in it, but not of a known one, which costs `tsc` a second each time.
  To check a change of this, switch between two branches with the real servers, because each one understands the events in its own way.
- `@codemirror/lsp-client` has gaps: errors of closed files, errors that have to be asked for, references in closed files,
  requests without a connection, and what a completion brings besides its name.
  So of its features only the documentation and the parameters are used, and `request` is replaced in `language.ts`.
- A file outside belongs to the server that has led there, which gets each change of its text like that of any other file.
  Other files outside have none, because a server would look at them as a part of the project.
  Their errors are not shown, and `applyEdit` changes none of them.
- The servers hear of a saved file outside, but never of the folders around it, or one could read the whole disk.
- Completion must never take what the user does not want.
  To check a change of `completion.ts`, type whole functions without wanting any completion: the result has to be exactly that.
- An edit of a server is applied only to exactly the text for which it was made, or nothing at all is changed, see `applyEdit`.

#### The page

- The build fails above the sizes in `vite.config.ts`, so a view that is not needed at the start is loaded with `lazy`.
  What the page loads at the start may import `documents.ts` only with `import()`, and an editor nothing of the language servers.
- A list that gives the focus back when it is closed must not close itself by that, or the next one closes with it, see `around.tsx`.
- What the user asks for gets the focus at once: the left pane, the middle or the pane at the bottom.
  What is in it takes the focus when it is ready, and only from there, see `mayTakeFocus`.
- On macOS, the shortcuts of the page have cmd, as those of CodeMirror do.
  So a new one is written with `mod`, and a click or a key is compared with `holdsMod` and never with `ctrlKey`.
  There, ctrl moves the cursor or deletes in a text, and only programs in a terminal use it.
- A click on a button or a border takes no focus, except on a name in a list, see `listenForPresses`.
  So a button that leads to another place gives it the focus itself.
- Colors, sizes and fonts are variables in `style.css`.
  xterm.js and CodeMirror take theirs from there.
- The page connects again for as long as it is open.
  So a test that calls `start` needs mocked timers, or it never ends.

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
- The mouse selects text in an input box to copy it, as in the transcript, and never moves the cursor.
  The selection is a range of the draft, so the copy has no breaks of wrapped rows, and each change of the draft or the cursor ends it.
- Tab completes, moves between fields or switches something in many places, and only then sends a follow-up, see `Composer::tab`.
  It sends nothing where the user can expect a completion, also when there is none, and nothing right after one.
  Otherwise, pressing it once too often would send half a message.
  For the same reason, a second tab right after one that has sent does nothing, see `App::input_key`,
  and one from before the start only completes, because it can be part of a pasted text.
  From a row below the input box, it only goes back to the draft.
- Every visible action hint has a click target where the interface draws it.
  Use the same handlers as for keys, and never turn text from a file, a model or a tool into a button.
  A click on a list item does what enter does, except for switches, and a click on a suggestion only completes it.
- The control under the pointer must still be the same when the button comes up, see `App::release_item`.
  A question has to be ready when the button goes down, and a later question must never get this answer.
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
- In prompts for the model, every line must change what the model does.
  Read each one as the model that gets it, and cut what it does not need to act: context, reasons, and what the input, a tool description or another prompt already says.
  Put the condition first and the most important rule first, give examples in place of definitions, and use the common term.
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
- `SAI_TEST_ANSWER_SECONDS` shortens the time to answer the question about a flagged call,
  and `SAI_TEST_DOWNLOADS` is an address in place of GitHub and npm for the language servers, both only in debug builds.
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
- `/provider` is the one place that adds, edits and removes what `/model` shows, so nobody has to edit `config.toml` for that.
  It has no list of known services, because such a list goes out of date.
  A new model goes to the end of the file, and an edit changes only the text of the values that the user has changed in the form.
  So the rest stays as the user wrote it, with its comments and the keys that the form does not have.
- The last model of a provider takes the provider with it, because one without described models offers all of its server.
- A new ID is a new name, which the choices in `state.json` and the agents get before the new config is used, see `App::rename_model`.
  `model` in `config.toml` stays, because the user wrote it, and the choice in `state.json` comes first.
- A removed model is no choice any more, so `state.json` forgets it as the last model and as the classifier, and a warning says the latter.
  A classifier that is only missing, for example because its server is down, stays, and auto mode asks.
- `/env` and `/provider` change `config.toml` through `config_text::edit`, which gets the places from the parser of `toml`.
  Then the new text is parsed and compared: it has to say what the user wanted, and everything else as before.
  Otherwise nothing is written, so `config_text::Draft` does not have to know every form of TOML.
  This does not see a lost comment, so a change in braces that would take one is refused.
  Nothing is written either when another program has changed the variable or the entry since the user opened it.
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
- One `sai serve` has all agents and all folders.
  A folder has its own shells and language servers, and closing it leaves every agent running.
  Their commands share the environment of the server, and its end or a crash ends all of them.
- Another folder in the page changes nothing in sai, not even its working directory.
  A sai that followed the page had to wait for its work and explain itself to the user and the model, which the owner did not want.
- What `sai serve` sets for sai is not set in a terminal, and no environment of Python is activated there.
  So a command does the same as in the terminal in which the server was started.
- `sai serve` never takes another port by itself and opens no browser.
  Other users can read the arguments of a program, and the address has the token.
- The first state of a folder without a repository is taken when the page looks at it first, and nothing in the folder shows that.
  A folder that was moved starts anew, because nothing says for certain that it is the same one.
- No axum, no git library, no file watcher, and no crate for the pseudo-terminal or the trash.
  They would add more to the program than the own code that replaces them.
  git runs as a program, so hooks, credentials and the config of the user count.
- The built page is not in git.
  Without it, `build.rs` embeds a page that says how to build it, so `cargo build` needs no Node.
- The middle has at most 2x2 groups, and nothing is split deeper.
  The page handles the pointer itself in a drag, because HTML drag events can hardly be tested.
- Deleting a file asks first, because no git brings an untracked one back, and the key for it is easy to hit.
- The language servers are in a table in `web/language`, and there is no setting for them and no way to add one.
  The program is the one that the user has installed in the view, or else that in `PATH`.
  It never comes from the project, because a cloned repository can have any program.
  Even `--version` runs outside of it, because a `rust-toolchain.toml` could make rustup run one.
- sai downloads a program only after a click and never updates one by itself.
  It takes the official releases and no package of `uv`, `npm` or `rustup`, because these programs can be missing.
  The settings of `tsc` turn off that it runs `npm` to load types for the packages of a project.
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
- Replacing everything asks first, because it can change hundreds of files, some of which no git brings back.
  Replacing in one file or one match does not ask.
- git decides whether a branch can be switched.
  The page asks nothing, stashes nothing, and cannot delete, rename or merge a branch.
- A discard asks no question, and a commit without a staged file is not offered instead of staging everything.
- xterm.js has no way to give its styles a nonce, so the CSP allows `unsafe-inline` for styles, and only for them.
- In other terminals, sai asks for the background only at its start.
  They could report a change with mode 2031, but crossterm 0.29 takes all keys after such a report for a part of it.
  Its main branch drops the report, so it still has no event for it.
- SSH does not pass on `COLORTERM`, so sai asks the terminal then whether it has all colors, see `colors::ask`.
  Konsole and tmux do not say it, and sai shows only the colors of their palette there.
- `sai serve` sets `TERM_PROGRAM`, and sai copies and pastes through the browser then.
  Its own tools would use the clipboard of the computer with the server.
- An image counts before a text on the clipboard, in the page as in a terminal.
  File managers add the path of a copied image, which means nothing on another computer.
  Spreadsheets add an image of the cells, and in the page **ctrl+shift+v** pastes their text.
- Over SSH, only `xclip` with a forwarded display reaches the clipboard of the user, see `has_forwarded_display`.
  sai uses it to paste and not to copy, because without `ForwardX11Trusted`, no other program could paste what it has copied.
