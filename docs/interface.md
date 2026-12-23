# Interface

All keys and commands, the input box, the message queue and the status line.

`/help` shows the most important keys and all commands.

## Keys

| Key | Action |
| --- | --- |
| **enter** | Send. While the agent works, the message is queued. |
| **ctrl+j**, **alt+enter**, **shift+enter** | Add a line. A `\` before **enter** does the same. |
| **↑**, **↓** | Go through earlier prompts of this folder, starting from an empty input. |
| **ctrl+p**, **ctrl+n** | Same as **↑** and **↓** in the input and in lists. |
| **ctrl+w**, **ctrl+u**, **ctrl+k** | Delete a word or to the start or end of the line. **ctrl+y** inserts it again. |
| **ctrl+_** | Undo. |
| **esc** | Interrupt or close. Queued messages return to the input. |
| **esc** twice | Go back to an earlier message, when nothing runs and the input is empty. |
| **ctrl+c** | Clear the input or interrupt. Twice to quit. |
| **ctrl+d** | Quit when the input is empty. |
| **ctrl+z** | Suspend sai. `fg` brings it back. |
| **tab** | Switch queued messages between steering and follow-up. |
| **alt+s** | Interrupt and send the queued messages now. |
| **alt+↑** | Edit the queued messages. |
| **alt+b** | Move the running command to the background. |
| **↓** | Select a subagent or the background tasks below the input. |
| **shift+tab** | Change the thinking level. |
| **ctrl+l** | Choose the model. |
| **ctrl+o** | Show or hide the details of all tool calls and thoughts. |
| **ctrl+g** | Edit the input in `$EDITOR`. |
| **ctrl+v** | Paste an image or text. |
| **pgup**, **pgdn**, wheel | Scroll. |
| **ctrl+home**, **ctrl+end** | Go to the start or the end of the conversation. |
| **ctrl+↑**, **ctrl+↓** | Go to the previous or next answer. On macOS **ctrl+option+↑** and **ctrl+option+↓**. |

Some terminals, such as GNOME Terminal and macOS Terminal, send the same code for **enter** and **shift+enter**.
Use **ctrl+j** there.
On macOS, **alt** is **option**.
It works as a key only when the terminal sends it as Meta, such as with "Use Option as Meta key" in Terminal.

## Commands

| Command | Action |
| --- | --- |
| `/model`, `/thinking` | Choose the model or the thinking level. |
| `/permissions` | Choose which tool calls need approval, see [permissions.md](permissions.md). |
| `/new`, `/resume` | Start or continue a session. `/clear` does the same as `/new`. |
| `/rewind` | Go back to an earlier message to change it. Files stay as they are. |
| `/cd <folder>` | Continue the session in another folder. |
| `/compact [focus]` | Summarize the conversation to free context. |
| `/agents`, `/bg` | View subagents or background tasks. **x** stops one. |
| `/pin` | Keep a message in view on the right, in windows of at least 90 columns. |
| `/copy` | Copy the last answer. |
| `/mcp` | Show MCP servers and their state. |
| `/skills` | Show the skills and why one was not loaded. |
| `/<skill>` | Use a skill, see [skills.md](skills.md). |
| `/help` | Show keys and commands. |
| `/quit` | Quit. Also `/exit`. |

## Input

- `@` completes a file or a folder. **tab** opens a folder.
- `!` runs a command yourself, such as `!git status`. The model sees the command and its output with your next message.
- Put a space first to send a message that starts with `/` or `!`.
- A long paste is shown as a label such as `[Pasted 120 lines]` and sent in full.

## Messages while the agent works

A message that you send while the agent works waits in the queue above the input.
Steering messages reach the model after its current tool calls, follow-ups once it is done.
**tab** switches between the two, **alt+↑** takes the messages back to the input, and **alt+s** interrupts and sends them now.

## What the screen shows

- The line below the input shows the model, its thinking level, the folder, the tokens in the context window and its size, and the permission mode.
- Finished tool calls are folded into one line, such as "Read 2 files, ran 1 command". A click on it shows the calls, and a click on the first or last row of a call or thought shows its details.
- Changes of files and rejected calls always stay in view.

## Copy and paste

Selected text is copied when the mouse button is released.
A double click selects a word and a triple click a line.
Hold **shift** while you drag to select with the terminal itself.

Copying uses `wl-copy`, `xclip` or `xsel` on Linux.
Without one, sai asks the terminal, and not every terminal does it.
Pasting with **ctrl+v** needs `wl-paste` or `xclip` on Linux.
On macOS, images need `pngpaste`.

## Notifications

sai notifies you through the terminal when it needs an answer or is done and you are elsewhere.
In tmux, `set -g focus-events on` lets sai know whether you are looking.

There are no themes and no options for keys.
sai follows the background color of the terminal.
