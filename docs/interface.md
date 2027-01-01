# Interface

All keys and commands, the input box, messages while the agent works and the status line.

## Keys

| Key | Action |
| --- | --- |
| **enter** | Send. While the agent works, the message steers it. |
| **ctrl+j**, **alt+enter**, **shift+enter** | Add a line. A `\` before **enter** does the same. |
| **↑**, **↓** | Go through what you typed before in this folder, starting from an empty input. |
| **ctrl+p**, **ctrl+n** | Same as **↑** and **↓** in the input and in lists. |
| **ctrl+a**, **ctrl+e** | Go to the start or end of the line. **ctrl+←** and **ctrl+→** go by word, on macOS **option+←** and **option+→**. |
| **ctrl+w**, **ctrl+u**, **ctrl+k** | Delete a word or to the start or end of the line. **ctrl+y** inserts it again. |
| **ctrl+_** | Undo. |
| **esc** | Close a list, leave shell mode or interrupt the agent. Waiting messages return to the input. Otherwise go to the end of the conversation, or from a subagent back to the main agent. |
| **esc** twice | Go back to a message or another branch, when nothing runs and the input is empty. Same as `/tree`. |
| **ctrl+c** | Clear the input, or interrupt when it is empty. With a subagent on screen, pause this one. Twice to quit when nothing runs. |
| **ctrl+d** | When the input is empty, close the panel on the right, or quit when no panel is on screen. |
| **ctrl+z** | Suspend sai. `fg` brings it back. |
| **tab** | Complete the command or path at the cursor, or send the message as a follow-up. When the input is empty, switch waiting messages between steering and follow-up. |
| **alt+s** | Interrupt and send the waiting messages now. |
| **alt+↑** | Edit the waiting messages. On Linux and Windows, VS Code uses this key itself when its terminal is split. |
| **alt+b** | Move the running command to the background, when the input is empty. |
| **↓** | Select a subagent or the background tasks below the input. **enter** opens them, **ctrl+x** stops a subagent, and **esc** or typing goes back to the input. |
| **shift+tab** | Change the effort. |
| **ctrl+l** | Choose the model. |
| **ctrl+o** | Show or hide the details of all tool calls and thoughts, also while sai asks for approval. |
| **ctrl+t** | Show or hide the full text of all thoughts, also in later sessions. |
| **ctrl+g** | Edit the input in `$VISUAL`, `$EDITOR` or `vi`. |
| **ctrl+v** | Paste an image or text. |
| **pgup**, **pgdn**, wheel | Scroll. |
| **ctrl+home**, **ctrl+end** | Go to the start or the end of the conversation. |
| **ctrl+↑**, **ctrl+↓** | Go to the previous or next answer. On macOS **ctrl+option+↑** and **ctrl+option+↓**. |
| **shift+↑**, **shift+↓** | Pin the previous or next message, while a pinned one is in view. |

Some terminals, such as GNOME Terminal, macOS Terminal and tmux, send the same code for **enter** and **shift+enter**.
Use **ctrl+j** there.
On macOS, **alt** is **option**.
It works as a key only when the terminal sends it as Meta, such as with "Use Option as Meta key" in Terminal.

macOS Terminal sends **shift+↑** and **shift+↓** without **shift**.
To use them there, add both to the keys of your profile, with the texts `\033[1;2A` and `\033[1;2B`.

There are no themes and no options for keys.

## Clicks

Click a key or the action beside it, such as **esc interrupt**, to do what the key does.
For paired keys such as **↑/↓** or **+/-**, click the one you want.
Press and release on the same control.
Dragging away cancels the click.

- Click a command, skill, file or folder suggestion to complete it.
  Press **enter** to send.
- In a list, click a row to do what **enter** does.
  Click the switch icon to toggle a skill or MCP server, or the first row of `/memory` to turn memory on or off.
  The hints below the list act on the selected row.
- In a form, click a field to focus it or an option to switch it.
- Click **Allow** or **Reject** to answer an [approval question](permissions.md).
- On the status line, click the model, effort or permission mode to choose another.
  Click tokens, cost or a plan limit to open `/usage`.
  With an empty input, click the folder to start `/cd` or the session name to start `/rename`.

## Commands

| Command | Action |
| --- | --- |
| `/model`, `/effort` | Choose the model or its effort. |
| `/provider` | Add a model and its server, Claude Code or Codex. **enter** on a model in the list changes it, and **x** removes one, see [models.md](models.md). |
| `/env` | Show the environment variables in `config.toml`. **enter** changes one, **a** adds one, and **x** deletes one, see [configuration.md](configuration.md). |
| `/permissions` | Choose which tool calls need approval, see [permissions.md](permissions.md). |
| `/new`, `/resume` | Start or continue a session. `/clear` does the same as `/new`. |
| `/tree` | Go back to a message or another branch of the conversation, see [sessions.md](sessions.md). Files stay as they are. `/fork` and `/rewind` do the same. |
| `/rename <name>` | Name the session, see [sessions.md](sessions.md). |
| `/cd <folder>` | Continue the session in another folder. |
| `/usage` | Show what fills the context window, the requests, tokens and cost of this session by model, with its subagents and side chats, and the limits and reset times of Claude and Codex plans. |
| `/compact [focus]` | Summarize the conversation to free context. |
| `/recap` | Show a short summary of the session, also while the agent works. |
| `/agents` | View subagents. **x** stops one, and **+** and **-** change how many run at once. |
| `/bg` | View background tasks. **x** stops one. |
| `/btw [question]` | Ask a side question in the panel on the right, also while the agent works. |
| `/pin` | Choose a message from a list to keep it in view in the panel on the right. **x** in the list removes it. |
| `/reload` | Read `config.toml`, `AGENTS.md`, skills, notes and `mcp.json` again, see [configuration.md](configuration.md). |
| `/memory` | Show the notes that the agent keeps for this project. **x** deletes one, and **space** on the first row turns memory off or on, see [memory.md](memory.md). |
| `/mcp` | Read the `mcp.json` files again and show the MCP servers with their state. **space** turns one off or on, see [mcp.md](mcp.md). |
| `/skills` | Read the skills again and show them, and why one was not loaded. **space** turns one off or on, see [skills.md](skills.md). |
| `/skill:<name>` | Use a skill, see [skills.md](skills.md). |
| `/help` | Show and search keys and commands. |
| `/quit` | Quit. Also `/exit`. |

`/model`, `/effort`, `/permissions`, `/provider` and `/resume` also take the choice directly, such as `/effort high`.

## Input

- `@` completes the path of a file or a folder.
  **tab** opens a folder.
  Files that `.gitignore` ignores are not listed, but you can type their path.
- **tab** after `/cd ` completes folders.
- After `/provider `, sai completes the models that it can change.
- `!` at the start turns on shell mode, in which you run a command yourself, such as `!git status`.
  The model sees the command and its output with your next message, or after its current tool calls when it is working.
  **esc**, or **backspace** at the start of the command, leaves shell mode and keeps the command as text.
- Put a space first to send a message that starts with `/` or `!`.
- A long paste is shown as a label such as `[Pasted 120 lines]` and sent in full.
  Paste the same text again right after the label to see the text itself.
- To attach an image, paste it with **ctrl+v**, or paste its path or drop the file into the terminal.
  The model needs `images = true`, see [models.md](models.md).

## Messages while the agent works

A message that you send while the agent works waits above the input.
**enter** sends a steering message, which reaches the model after its current tool calls.
**tab** sends a follow-up.
Follow-ups are sent one at a time, each when the agent is done with everything before it.
When nothing runs, both send the message at once.

**tab** sends no slash commands except `/skill:<name>`, and runs nothing in shell mode.
Right after it has completed something, type or move the cursor before you send with it.

When the input is empty, **tab** makes follow-ups of all waiting messages, or steering messages when all are follow-ups already.
**alt+↑** takes them back to the input, and **alt+s** interrupts and sends all of them now.

**esc** does not stop subagents and background tasks.
Their results wait for your next message.
A recap that is being made goes on too, until you press **esc** again.

## What the screen shows

- The line below the input shows the name that you gave the session with `/rename`, the model, its effort, the folder, the tokens in the context window with its size, what the session has cost, and the permission mode.
  The cost includes the subagents and side chats of the session.
  It needs the prices of the model, except with Claude Code, see [models.md](models.md).
  With Claude Code or Codex, it also shows how much of each reported limit is used up.
  For example, `5h 37% 7d 81%` means 37% of the five-hour limit and 81% of the weekly limit.
  Open `/usage` for the reset times.
- Subagents that run, wait or are paused are listed below the input, with `●` for the conversation on screen.
  Each row shows the model of the subagent, how long it has worked, and the tokens in its context window.
  A click on one shows it, and a click on "… more" lists all.
  With a subagent on screen, the line below the input is about this one, with its own cost, see [tools.md](tools.md).
- A click on the number of background processes and watchers at the bottom lists them.
- `●` marks a tool call that runs, and `○` one that waits.
- Finished tool calls are folded into one line, such as "Read 2 files, ran 1 command".
  A click on it shows the calls.
- Calls that read, search or change [memory](memory.md) stay visible with a heading of their own.
- `✓ skill <name>` says that the model has got the text of a skill, from your `/skill:<name>` or because it has read it by itself.
  A click on it shows the text.
- A click on the first or last row of a call or thought shows its details, and a click anywhere in them closes them.
  **ctrl+o** shows or hides the details of all.

## The panel on the right

The panel shows the side chat of `/btw`, or else the message that you chose with `/pin`.
Drag the line on its left to change the width.
**ctrl+d** with an empty input, or a click on the **x** in its corner, closes the side chat or removes the pinned message.

`/btw why this file?` asks a question about the conversation, and `/btw` alone opens the panel or goes back to it.
The model answers from the conversation so far, and the main conversation stays as it is.
It can also read files, search and load web pages for the answer, but change nothing and run no commands, see [tools.md](tools.md).
Commands such as `/model` work there too, but `!` and `/skill:<name>` are sent as text.

These keys work while the cursor is in the panel.
A click on an input moves the cursor there.

| Key | Action |
| --- | --- |
| **enter**, **tab** | Ask. While an answer arrives, the question waits. |
| **esc** | Interrupt the answer and its tool calls, or go back to the main input. The panel stays open. |
| **ctrl+c** | Clear the input, then interrupt, then close the side chat. |
| **ctrl+d** | Close the side chat when its input is empty. `/btw` shows it again. |
| **ctrl+x** | Clear the side chat, also while an answer arrives. What you typed stays in the input, and the old side chat stays in the folder of the session. |
| **pgup**, **pgdn**, **ctrl+o** | Same as in the main view. |

In windows with less than 90 columns, the side chat takes the place of the conversation while the cursor is in it, and a pinned message is hidden.

## Copy and paste

Selected text is copied when the mouse button is released, in the conversation, in the panel and in the input.
A double click selects a word and a triple click a line.
A large paste in the input is copied as its text, and not as its label.
Hold **shift** while you drag to select with the terminal itself, or **option** in iTerm2 and **fn** in macOS Terminal.

Copying uses `wl-copy`, `xclip` or `xsel` on Linux.
Over SSH, or without one of them, it depends on the terminal.
GNOME Terminal and macOS Terminal do not support it.
Pasting with **ctrl+v** needs `wl-paste` or `xclip` on Linux.
On macOS, images need `pngpaste`.

Over SSH, paste text with the key of the terminal, such as **ctrl+shift+v**.
For images, there are two ways:

- Connect with `ssh -X` and install `xclip` on the computer with sai.
  Then **ctrl+v** pastes images and text from your computer.
  On some systems, this ends after 20 minutes.
  Then connect with `ssh -X -o ForwardX11Timeout=0`.
- Use `sai serve`, see [Web support](web.md).

## Notifications

sai notifies you through the terminal when it needs an answer or is done and you are elsewhere.
In tmux, `set -g focus-events on` lets sai know whether you are looking.
Detach and attach again after you set it.
