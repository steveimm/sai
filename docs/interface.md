# Interface

All keys and commands, the input box, the message queue and the status line.

`/help` shows the most important keys and all commands.

## Keys

| Key | Action |
| --- | --- |
| **enter** | Send. While the agent works, the message is queued. |
| **ctrl+j**, **alt+enter**, **shift+enter** | Add a line. A `\` before **enter** does the same. |
| **↑**, **↓** | Go through what you typed before in this folder, starting from an empty input. Cleared drafts are there too. |
| **ctrl+p**, **ctrl+n** | Same as **↑** and **↓** in the input and in lists. |
| **ctrl+a**, **ctrl+e** | Go to the start or end of the line. **ctrl+←** and **ctrl+→** go by word. |
| **ctrl+w**, **ctrl+u**, **ctrl+k** | Delete a word or to the start or end of the line. **ctrl+y** inserts it again. |
| **ctrl+_** | Undo. |
| **esc** | Close a list or interrupt the agent. Queued messages return to the input. |
| **esc** twice | Go back to an earlier message, when nothing runs and the input is empty. |
| **ctrl+c** | Clear the input, or interrupt when it is empty. Twice to quit when nothing runs. |
| **ctrl+d** | When the input is empty, close the panel on the right, or quit when no panel is on screen. |
| **ctrl+z** | Suspend sai. `fg` brings it back. |
| **tab** | Switch queued messages between steering and follow-up, when the input is empty. |
| **alt+s** | Interrupt and send the queued messages now. |
| **alt+↑** | Edit the queued messages. |
| **alt+b** | Move the running command to the background. |
| **↓** | Select a subagent or the background tasks below the input. |
| **shift+tab** | Change the effort. |
| **ctrl+l** | Choose the model. |
| **ctrl+o** | Show or hide the details of all tool calls and thoughts, also while sai asks for approval. |
| **ctrl+g** | Edit the input in `$VISUAL`, `$EDITOR` or `vi`. |
| **ctrl+v** | Paste an image or text. |
| **pgup**, **pgdn**, wheel | Scroll. |
| **ctrl+home**, **ctrl+end** | Go to the start or the end of the conversation. |
| **ctrl+↑**, **ctrl+↓** | Go to the previous or next answer. On macOS **ctrl+option+↑** and **ctrl+option+↓**. |

Some terminals, such as GNOME Terminal, macOS Terminal and tmux, send the same code for **enter** and **shift+enter**.
Use **ctrl+j** there.
On macOS, **alt** is **option**.
It works as a key only when the terminal sends it as Meta, such as with "Use Option as Meta key" in Terminal.

## Commands

| Command | Action |
| --- | --- |
| `/model`, `/effort` | Choose the model or its effort. |
| `/permissions` | Choose which tool calls need approval, see [permissions.md](permissions.md). |
| `/new`, `/resume` | Start or continue a session. `/clear` does the same as `/new`. |
| `/fork` | Continue in a copy of the session. The original stays as it is, see [sessions.md](sessions.md). |
| `/rewind` | Go back to an earlier message to change it. Files stay as they are. |
| `/cd <folder>` | Continue the session in another folder. |
| `/usage` | Show what fills the context window, and the requests and tokens of this session by model. |
| `/compact [focus]` | Summarize the conversation to free context. |
| `/agents`, `/bg` | View subagents or background tasks. **x** stops one. |
| `/btw [question]` | Ask a side question in the panel on the right, also while the agent works. |
| `/pin` | Keep a message in view in the same panel. **x** in the same list removes it. |
| `/mcp` | Read the `mcp.json` files again and show the MCP servers with their state, see [mcp.md](mcp.md). |
| `/skills` | Show the skills and why one was not loaded. |
| `/<skill>` | Use a skill, see [skills.md](skills.md). |
| `/help` | Show keys and commands. |
| `/quit` | Quit. Also `/exit`. |

`/model`, `/effort`, `/permissions` and `/resume` also take the choice directly, such as `/effort high`.

## Input

- `@` completes the path of a file or a folder. **tab** opens a folder. Files that `.gitignore` ignores are not listed, but you can type their path.
- **tab** after `/cd ` completes folders.
- `!` runs a command yourself, such as `!git status`. The input then starts with a colored `!` in place of `›`. The model sees the command and its output with your next message, or after its current tool calls when it is working.
- Put a space first to send a message that starts with `/` or `!`. sai does it for pasted text that starts with `!`.
- A long paste is shown as a label such as `[Pasted 120 lines]` and sent in full. Paste the same text again right after the label to see the text itself.
- To attach an image, paste it with **ctrl+v**, or paste its path or drop the file into the terminal. The model needs `images = true`, see [models.md](models.md).

## Messages while the agent works

A message that you send while the agent works waits in the queue above the input.
By default it is a steering message, which reaches the model after its current tool calls.
Follow-ups are sent one at a time, each when the agent is done with everything before it.
**tab** switches all waiting messages between the two, **alt+↑** takes them back to the input, and **alt+s** interrupts and sends them now as one message.

**esc** does not stop subagents and background tasks.
Their results wait for your next message.

## What the screen shows

- The line below the input shows the model, its effort, the folder, the tokens in the context window and its size, running background tasks, and the permission mode. The tokens are yellow from 85 percent.
- The conversation starts with the version of sai, the folder, the files with instructions and the number of skills and MCP servers. They are those of the current folder, also in a continued session. **ctrl+home** goes there.
- Short messages, such as "Copied 12 characters.", appear for a few seconds on the right above the input.
- The `●` in front of a tool call blinks while the call runs. `○` marks a call that waits.
- Finished tool calls are folded into one line, such as "Read 2 files, ran 1 command". A click on it shows the calls, and a click on the first or last row of a call or thought shows its details.
- Changes of files and rejected calls always stay in view.
- A conversation or a long text in a dialog that does not fit has a scroll bar on the right. Drag it, or click above or below it to jump there.

## The panel on the right

The panel shows the side chat of `/btw` or the message that you chose with `/pin`.
When there are both, the side chat is in front.
Drag the line on the left of the panel to change its width, which sai keeps for the next time.
**ctrl+d** with an empty input, or a click on the **x** in its corner, closes the side chat or removes the pinned message.

`/btw why this file?` asks a question about the conversation, and `/btw` alone opens the panel to type one or to go back to it.
The agent goes on with its work, and nothing of the side chat enters the main conversation.
The model of the session answers from what it knows and uses no tools.
It sees the main conversation as it is when you ask, and what was said before in the side chat.
A question that fails stays on screen, but later ones are sent without it.
What you type in the panel is a question, also when it starts with `!` or the name of a skill. Only commands of sai, such as `/quit`, do the same as in the main input.

These keys work while the cursor is in the panel. A click on an input moves the cursor there.

| Key | Action |
| --- | --- |
| **enter** | Ask. While an answer arrives, the question waits. |
| **esc** | Interrupt the answer, or go back to the main input. The panel stays open. |
| **ctrl+c** | Clear the input, then interrupt, then close the side chat. |
| **ctrl+d** | Close the side chat when its input is empty. `/btw` shows it again. |
| **pgup**, **pgdn**, **ctrl+o** | Same as in the main view. |

In windows with less than 90 columns, the side chat takes the place of the conversation while the cursor is in it, and a pinned message is hidden.

## Copy and paste

Selected text is copied when the mouse button is released.
A double click selects a word and a triple click a line.
Hold **shift** while you drag to select with the terminal itself, or **option** in iTerm2 and **fn** in macOS Terminal.

Copying uses `wl-copy`, `xclip` or `xsel` on Linux.
Over SSH, or without one of them, sai asks tmux or the terminal, and not every terminal does it.
GNOME Terminal does not.
Pasting with **ctrl+v** needs `wl-paste` or `xclip` on Linux.
On macOS, images need `pngpaste`.
Over SSH, **ctrl+v** cannot read the clipboard of your computer, so paste text with the key of the terminal, such as **ctrl+shift+v**.

## Notifications

sai notifies you through the terminal when it needs an answer or is done and you are elsewhere.
In tmux, `set -g focus-events on` lets sai know whether you are looking.
Detach and attach again after you set it.

There are no themes and no options for keys.
sai follows the background color of the terminal.
