# Web support

How to use sai in a browser next to the files of a project, also from another computer, and its keys.

```bash
sai serve                  # show sai for this folder in the browser
sai serve --port 7241      # listen on another port than 7240
sai serve --host 10.0.0.5  # listen on another address than 127.0.0.1, see below
```

Open the address that it prints.
It has a token, which is a new one after each start, and whoever has it can run commands on this computer.
When the token of a page is out of date, the page asks for the new one.
**ctrl+c** ends the server, all its agents and all terminals.
When a script has started it with `&`, use `kill`, because the shell turns **ctrl+c** off for it.

- The page shows the same interface as sai in a terminal, with its [keys and commands](interface.md).
- **ctrl+v** pastes an image or text from the computer with the browser, and **ctrl+shift+v** only the text, such as that of cells in a spreadsheet.
  On macOS, use **cmd** in place of **ctrl**.
  While an image is on its way, all keys wait for it, also **esc**.
- The terminal shows what happens: pages that come and go, a login with a wrong token, files, commits and branches that have changed,
  what starts and ends, and what has failed.
  Changes on disk, also those of sai, appear while a page with this folder is visible.
- `serve` is a command only when nothing but options follow.
  Everything else is a prompt, such as `sai serve the page`.

## Folders and agents

The two buttons at the top left choose the folder in the editor and the agent in the chat.
They can work in different folders.
A bookmark opens the folder in the editor.

- Click the folder to open another one.
  Type a part of its name, or a path such as `~/projects/` to list the folders below it.
  **tab** puts the selected folder into the field.
- **enter** opens the folder in this tab and keeps the same agent, even before its first message.
  **ctrl+enter** (**cmd+enter** on macOS) or the middle mouse button opens a new tab with a new agent in that folder.
- The `✕` of an open folder closes it and its shell terminals, after a question when a program runs in one of them.
  Agents keep running.
  The tabs of the closed folder keep their unsaved text and **Open again** brings the folder back.
- Click the agent to list the running agents and their working directories.
  `●` marks the one in this tab.
  Choose another to continue its conversation or **New agent** to start one in the folder of the editor.
  The previous agent keeps its conversation, draft and tasks.
- An agent shows `sai-<session ID>` until you give the session a name with `/rename`.
  `/new` starts a new session in the same agent and working directory.
  `/cd` changes the working directory of the agent and leaves the editor where it is.
- Reloading the page keeps the same agent.
  Closing a tab leaves the agent running.
  Several tabs can use the same agent.
  They share the conversation and draft, and the last tab used sets the size and colors and handles input.
  In a tab of another size, the first click only turns to it.
- `/quit` stops the attached agent for every tab using it.
  To stop any agent, click its `✕` in the agent list and confirm.
  With no agent attached, press **enter** in the chat to start one or choose **Attach existing agent**.
- The commands of sai and the terminals have the environment in which you have started `sai serve`, in all folders.
  The variables of `[env]` in `config.toml` are only for sai and its commands.

## Page

- The bar at the top names the folder, the attached agent and the version of sai.
- **Code** has a strip of icons, the pane on the left, the middle with a pane at its bottom, and sai on the right.
  **Chat** has only sai.
  **Terminal** fills the space below the bar with the shell and its tabs.
  Returning to **Code** restores the panes and their sizes.
- In **Code**, the first three icons in the bar show or hide the pane on the left, that at the bottom, and sai.
  A filled part means that the pane is open.
  The one of sai has a `●` when sai has finished or needs an answer while you do not see it.
- A click on the icon of the open view closes the pane on the left.
- The sun or the moon in the bar switches the page and sai between light and dark.
  The first time, the colors are as the system.
- The icon at the bottom left lists all shortcuts.
  Type words of an action to filter them, such as `next match`.
- Drag the borders between the panes, between groups of files and between both columns of a diff, or select one with **tab** and move it with the arrow keys.
- After a list of matches or changes has moved, its buttons do nothing for half a second.

On macOS, use **cmd** in place of **ctrl** for the shortcuts of the page and the editor, such as **cmd+s**.
Only **ctrl+shift+g**, **ctrl+`**, **ctrl+space** and the keys that programs in a terminal have themselves, such as **ctrl+c**, stay as they are.
When Firefox is in full screen there, **cmd+shift+f** ends that.

| Key | Action |
| --- | --- |
| **alt+1**, **alt+2**, **alt+3** | Show Code, Chat or Terminal. On macOS: **cmd+1**, **cmd+2**, **cmd+3**. |
| **ctrl+shift+e** | Show the files. |
| **ctrl+shift+f** | Show the search, for the selected text of the editor. |
| **ctrl+shift+g** | Show the changes. |
| **ctrl+shift+x** | Show the language servers. |
| **ctrl+p** | Open a file by its name or its path, see below. |
| **ctrl+l** | Put the selected file and lines into the input of sai, such as `@src/main.rs#10-20`. |
| **ctrl+b** | Show or hide the pane on the left. |
| **ctrl+j** | Show or hide the pane at the bottom, with the errors and the terminals. |
| **ctrl+`** | Go to the terminal, and back. |
| **ctrl+alt+b** | Show or hide sai. |
| **ctrl+s** | Save the selected file. |
| **alt+w** | Close the selected tab of the middle. |
| **ctrl+enter** | In the message of the changes: commit, but never push. |
| **f7**, **shift+f7** | Go to the next or the previous change of the selected file. |
| **alt+←**, **alt+→** | Go back to the place before the last jump, or forward again. On macOS: **ctrl+-**, **ctrl+shift+-**. |

While sai or a terminal has the focus, it gets every key, except **alt+1** to **alt+3**, **ctrl+`**, **ctrl+alt+b** and those with **ctrl+shift**.
So **ctrl+p** and **ctrl+l** open a file and name one only when the focus is elsewhere.
On macOS, all shortcuts with **cmd** work there too.

**ctrl+click** on a path in sai or in a terminal, such as `src/main.rs:12`, opens the file at this line.
While **ctrl** is held, a path of an existing file is underlined.
It can be anywhere on the disk, see "Files outside of the folder" below.
A path without a folder at its start counts from the folder of that sai, or from the one in which the terminal has started.

Firefox uses **ctrl+w**, **ctrl+t** and **ctrl+n** itself.
To use them in sai, and **ctrl+w** to close a tab of the middle, open `about:keyboard` and clear them there.
On macOS, sai gets them anyway, and only **cmd+w** for a tab of the middle needs this.
This counts for all pages.

## Terminals

Click **Terminal** in the top bar to use the selected terminal on its own.
If the folder has no terminals, sai starts your shell, the program in `SHELL`.
In **Code**, **ctrl+`** opens a terminal in the pane at the bottom and goes back when you press it again.
In **Terminal**, the same key returns to **Code**.

- Both views use the same terminals.
  Switching views keeps running commands and scrollback.
- Each folder remembers which terminal you selected.
  When you return, sai shows that terminal if it is still running.
- `+` starts another one, and each tab has the name of the program that runs in it.
- A terminal goes on when you close the pane or the page, and all tabs of the browser with this folder show it.
  After a reload, you see the end of its output.
- `exit` or the `✕` of a tab ends the terminal, and the `✕` asks first when a program runs in it.
  What the shell has started in the background and what you have stopped with **ctrl+z** count too, and end with it, also with `nohup`.
  Closing the last terminal in **Terminal** takes you back to **Code**.
- **ctrl+shift+c** copies the selected text, and **ctrl+shift+v** pastes, on macOS **cmd+c** and **cmd+v**.
  A right click has both in the menu of the browser.
- After an output that is faster than the page can show, only its end is there.

## Files

- A click on a file shows it in a tab with an italic name, which the next click on a file takes again.
  It becomes a normal tab when you edit the file, double-click the file or the tab, or open the file with **enter**.
- The list opens the folders of a file and scrolls to it when you open the file in another way, such as with **ctrl+p**.
- The icons above the list create a file or a folder and close all folders.
  The new one goes into the selected folder, or next to the selected file.
- Folders that each have only the next one share a row, such as `src/main`.
  A right click there is about the one below the pointer, and the keys are about the last one.
- The path of the selected file is above its text.
  A click on a part of it lists what is next to this part, with the keys of the list on the left, and **esc** closes it.
  A click on a folder there opens it in its place, and one on a file shows this file.
- While you scroll through an open folder, its row and those of the folders around it stay at the top.
  A click on one closes it.
  They take at most 7 rows and less than half of the list, and the outermost ones come first.
- A right click has **New file**, **New folder**, **Rename** and **Delete**.
  The name of a new one can have a `/`, which creates the folders too.
  A deleted file cannot be brought back here, and a folder is deleted with its content.
- **Add to sai** in this menu or on a tab puts the file or the folder into the input of sai, such as `@src/main.rs` or `@src/`.
- **Copy path** copies the whole path, and **Copy relative path** the one in this folder.
  A right click on a tab of the middle has both too.
- A changed file has the color and the letter of its change, see "Changes" below, and the folders around it have the color.
  A folder with several kinds of changes has the color of a conflict, or else that of a modified file.
  A deleted file is only in the list of changes.
- Files that git ignores are dim, and `.git` is not shown.
- A link that leads out of this folder can only be renamed or deleted.
- The menu of a right click also has **Download**, **Upload** and **Upload folder**, see "Download and upload" below.

| Key | Action |
| --- | --- |
| **↑**, **↓**, **home**, **end** | Go to another file. |
| **→**, **←** | Open or close a folder, or go into it or out of it. |
| **enter** | Open the file and go to the editor. |
| **f2** | Rename. |
| **delete** | Delete, after a question. On macOS: **fn+delete**. |

**ctrl+p** finds a file by any letters of its path in their order, such as `wsrs` for `src/web/files/search.rs`.
Add a line with `search.rs:12`.
It leaves out what git ignores, and in a very large folder, it knows the first 50,000 files and folders.

### Select and move

- **ctrl+click** (**cmd+click** on macOS) adds a row to the selection or removes it, and **shift+click** selects all rows up to this one.
  **esc** or a normal click ends it.
- Drag files and folders onto a folder to move them there, onto a file to move them next to it, or onto the empty area or the name above the list
  to move them to the top.
  A row that is selected takes all others along.
- The folder that gets them is marked, and a closed one opens after a moment.
  The list scrolls when you are near its top or bottom.
  **esc** ends a drag.
- Open tabs follow with their unsaved text.
- When a file with this name is there, the page asks before it replaces that, see "What is replaced" below.
- **Delete**, **Add to sai**, **Download** and **Copy path** are about all selected rows when you right click one of them, and so is the key **delete**.

### Download and upload

They copy files between this folder and the computer with the browser.

- **Download** in the menu of a right click saves a file, or a folder as a `.zip`.
  Several selected rows come as one `.zip`.
  Below all files, the menu is about the whole folder of the project.
- A `.zip` has everything in the folder, also `.git` and what git ignores.
  A link in it stays a link.
- Firefox leaves out a dot at the start of the name, so `.env` is saved as `env`.
- With six downloads at once, the page has to wait until one of them has ended, also to save a file.
- **Upload** asks for files and **Upload folder** for a folder.
  Both put them into the folder of the right click, or next to the file.
- You can also drag files and folders from your system to the list.
- Firefox leaves out links in a folder, and **Upload folder** also leaves out folders without a file.
- The line below the list shows the progress, and its `✕` cancels.
  The files appear when all of them have arrived, so after a cancel or a lost connection, nothing has changed.
- Until then, they are in a dim folder whose name starts with `.sai-upload-`.
  When one is left without an upload, for example because the computer was turned off, delete it.
- One upload runs at a time, and it ends when you close or reload the page.

### What is replaced

- A folder that you move or upload onto one with the same name is merged with it.
  Files that only the old folder has stay.
  This counts for `.git` too, so do not merge two repositories in this way.
- The page lists the files that are there already and asks once for all.
  **Replace** moves the old ones to the trash of the computer with `sai serve`.
- A file with unsaved text in this page is not replaced.
  Save or close it first.
- When the computer is turned off while files are replaced, one of them can be left with a name such as `.sai-move-1a2b3c4d-run.sh`.
  It is the new one, and the old one is still in its place or in the trash.

### Files outside of the folder

You can open, edit and save any text file that you may write on this computer, and look at images, videos, sounds and PDFs.

- In **ctrl+p**, type a path that starts with `/`, `~/` or `../`, such as `~/.sai/config.toml:12`.
  The list then has the files and folders at this place, and hidden ones after a dot.
  **tab** completes the selected one, and **enter** opens a file or goes into a folder.
- **ctrl+click** opens one from sai or a terminal, and a definition can lead to one.
- The tab has the folder of the file behind its name.
  A link opens the file to which it leads.
- The page does not create, rename, move, delete, download or upload files there.
  The list on the left, the search in all files and the changes leave them out.

## Files side by side

The middle can have up to four groups of tabs: two next to each other or one above the other, and each of these split once more the other way.

- Drag a file from the list on the left, or a tab, over the middle.
  The area where it would go is blue until you let go.
- At an edge of a group, it gets a new group on that side.
  In the middle of a group or on its tabs, it opens in that group.
  When there is no room for another group, the edges count as the middle.
- **esc** ends a drag, and then nothing changes.
  A file that you let go over the list on the left is moved there, see "Select and move" above.
- A tab that you drag takes its unsaved text, its cursor and its scroll position along, and is no longer a preview.
- The same file can be open in several groups.
  All show the same text, each at its own place, and only the last tab asks about unsaved text when you close it.
- Drag the border between two groups to change their size.
- A group is gone when its last tab is closed, and the others take its space.

The group in which you have clicked or typed last is the focused one, and only its selected tab is blue.
Files open there, such as from the list, the search, the changes, **ctrl+p** and a definition.
The shortcuts are about it too, such as **ctrl+s**, **alt+w**, **f7** and **ctrl+l**, and so is the line at the bottom.

The page keeps the groups, their tabs and their sizes for each folder.

## Search

- The search looks in all files of this folder.
  It leaves out what git ignores, `.git`, links and binary files.
  It names files that are larger than 5 MB or that it cannot read, and folders that it cannot open.
  It also names a folder whose `.gitignore` is far too large and leaves it out, or the file itself when it is at the top: then no rules count.
  It looks at what is on disk, so not at unsaved text.
- The three switches are for upper and lower case, whole words and [regular expressions](https://docs.rs/regex/latest/regex/#syntax).
  A match is always in one line.
- `…` shows the fields for the files to include and to exclude.
  When they are hidden and have a text, `…` is blue, because they still count.
  Write several patterns with commas between them:
  - `*.py` counts in every folder.
  - `apps` or `apps/one` counts for each folder with this name with all that is in it, and for each file with this name.
  - `./apps` counts only for the one at the top of the project.
  - `src/**/test` has any number of folders in its middle, and `*.{ts,tsx}` has two ends.

  A file that git ignores is never searched, also when a pattern names it.
- The list ends after 10,000 matches.
- A click on a match shows it in the tab with the italic name.
  **enter** or a double-click opens it in a normal tab.
- The list does not follow later changes on disk.
  **enter** in the field searches again.
- The buttons to replace are in the rows for one match and for one file, and next to the second field for all.
  They replace only what the list shows, and nothing brings the old text back, except **ctrl+z** in a file that is open.
- A file that has changed since the search is not replaced, and neither is one with unsaved text.
  The page names both.
  Save the file, search again and replace the rest.
- Without a regular expression, `\n` in the first field is a backslash and an n, and in the second field it always is.
- With a regular expression, `$1` in the replacement stands for the first group, `$&` for the whole match and `$$` for a dollar sign.

## Editor

- A `●` in a tab marks unsaved text.
  It is still there after the page is loaded again, unless a line above the text says that there is no room.
  It belongs to this tab of the browser: another one shows the version on disk, and closing the tab loses it, after a question.
- When sai or another program changes a file without unsaved text, the editor shows the new version, and **ctrl+z** goes back.
- When it changes one with unsaved text, a line says so, and the file cannot be saved at first.
  **Compare** shows both versions, and **Save** overwrites the one on disk after that.
  **Load** takes the version on disk, for the whole file or for one place.
  Above 5 MB, **Keep my text** takes the place of **Compare**, so that **Save** overwrites the version on disk.
- Behind the line with the cursor stands the commit that has changed it last, with its author and its age.
  Next to the line numbers, a green bar marks new lines, a blue one edited lines, and a red triangle a place where lines were removed.
  The scroll bar has marks in the same colors at its left edge.
  Files above 500 KB and new files have nothing of this.
- A right click on selected text has **Add to sai**, which does the same as **ctrl+l**.
  **shift** and a right click opens the menu of the browser.
- A file above 10 MB opens after a click on **Open anyway**, and one above 100 MB cannot be opened.
  When a large file changes on disk, a line says so, and **Load** reads it again.
- Unsaved text above 5 MB is lost when the page is loaded again, and a line says so.
- Binary files and text that is not UTF-8 cannot be opened, apart from these:

| Files | Endings |
| --- | --- |
| Images | png, jpg, jpeg, gif, webp, avif, bmp, ico, svg |
| Videos | mp4, webm, mov, m4v, ogv, mkv |
| Sounds | mp3, wav, ogg, oga, opus, flac, m4a, aac |
| PDFs | pdf |

A click on an image shows it at its real size, and a second one fits it into the pane.
The button at the right of the path switches between an SVG and its text.
A PDF opens in the viewer of the browser, where **ctrl** and a click open a link in a new tab.
The changes and the commits show such files before and after.

| Key | Action |
| --- | --- |
| **ctrl+f** | Search and replace in the file, and **esc** to close it. The count shows the current match and the total. |
| **f3**, **shift+f3** | Go to the next or the previous match. |
| **ctrl+alt+g** | Go to a line. |
| **alt+z** | Switch word wrap on or off, in all files. A diff in one column always wraps long lines. |
| **ctrl+z**, **ctrl+y** | Undo and redo. On macOS: **cmd+z**, **cmd+shift+z**. |
| **ctrl+d** | Select the word at the cursor, or add the next match to the selection. |
| **alt+click** | Add a cursor. |
| **shift+alt+↑**, **shift+alt+↓** | Add a cursor above or below. On macOS: **cmd+alt+↑**, **cmd+alt+↓**. |
| **ctrl+shift+alt+↑**, **ctrl+shift+alt+↓** | Copy the lines. On macOS: **shift+alt+↑**, **shift+alt+↓**. |
| **ctrl+/** | Turn the lines into a comment, or back. |
| **alt+↑**, **alt+↓** | Move the lines. |

The switches next to the search and above the selection with **ctrl+d** match case, match whole words or use a regular expression.
With **ctrl+d**, they apply to the next selections.
The scroll bar marks the matches.

## Language servers

With the language server of a language, the editor shows errors, documentation and completions, finds definitions and references,
renames, and fixes errors.
It also colors names by what they stand for, such as a parameter wherever it is used.
This works in the diff too.
In the editor and in editable diffs, the scroll bar has a red mark for each error and a yellow one for each warning at its right edge.
A file above 500 KB gets nothing of this, and the line at the bottom says so.
The server starts with the first file of its language.
When it is missing, the line at the bottom offers to install it.

| Language | Program | Comes from |
| --- | --- | --- |
| Rust | `rust-analyzer` | [GitHub](https://github.com/rust-lang/rust-analyzer/releases) |
| Python | `ty` | [GitHub](https://github.com/astral-sh/ty/releases) |
| TypeScript, JavaScript | `tsc` | [npm](https://www.npmjs.com/package/typescript) |
| C, C++ | `clangd` | [GitHub](https://github.com/clangd/clangd/releases), not for Linux on ARM |

The view "Languages" lists them, with the parts of this project for which each one runs and the memory that it uses there.

- **Install** downloads the latest version to `~/.sai/servers` and checks it.
  It goes on when you close the page.
- **Update** appears when there is a newer version.
  sai looks for one only while the view is open.
- **Start** and **Stop** count for this project.
  A server that you have stopped stays off until you start it or load the page again.
- **Remove** deletes an installed one.
  Like **Install** and **Update**, it counts for all folders.
- One that is in `PATH` when you start `sai serve` works too, and the list shows where it is.
  An installed one is used before it.
  `tsc` has to be that of TypeScript 7 or later.

**rust-analyzer runs code of the project**: its build scripts and macros, as `cargo build` does.
So open Rust files only in a project that you trust.

| Key | Action |
| --- | --- |
| **f12**, **ctrl+click** | Go to the definition. |
| **shift+f12** | List the references. **enter** or a double-click opens one. **esc** closes the pane, and in the text it brings back what the pane had before. |
| **f8**, **shift+f8** | Go to the next or the previous error or warning in the file. |
| **f2** | Rename, in all files of the project. **enter** takes the new name, and **esc** gives up. |
| **ctrl+.** | Show the fixes for the place of the cursor. A `◆` next to the line marks that there are some for an error. |
| **ctrl+space** | Show the completions. They also open while you type, and **enter** or **tab** takes one. |
| **ctrl+shift+space** | Show the parameters of a call. |

A right click has most of them too.

A completion with the name of a module or a file at the right also adds the import, and **ctrl+z** takes back both.
These come after the names that are there already.
When you have typed such a name in full, **enter** ends the line, and only **tab** adds the import.
They are left out where you give something a new name and at the start of a line, unless you press **ctrl+space** there.

A rename changes the open files in the editor and all others on disk, and so does a fix.
When several files change, those that were saved before are saved again, and one with other unsaved text stays unsaved.
**ctrl+z** takes it back only in the file in which you press it.
When one of the files cannot be changed, or changes in the meantime, none is changed, and the page names it.
Only an open file that cannot be saved keeps the change as unsaved text.

The line at the bottom counts the errors and warnings of the open files, and those that `cargo` finds in all others.
A click lists them in the pane at the bottom.
It also has the server:

- `○` means that it starts or works on the project, or that another tab uses it.
  Click into this tab to get it back.
- `●` means that it is ready.
- `✗` means that it does not run, and the tooltip has the reason.
  The button next to it installs or starts it.
- `■` means that you have stopped it.

### Python environments

The line at the bottom has the Python environment of the selected file, such as `.venv 3.13`.
It is the `.venv` in the nearest folder above the file, or else in the project, or else the one of the terminal in which `sai serve` was started.
So the parts of a project can have different ones, and each one that is in use gets a `ty` of its own.
**f2** and **shift+f12** in such a part leave out the files outside of it.

A click opens a list to choose another one: those in the project, those of conda, or any path that you type.
The choice counts for this part of the project, and is kept in `~/.sai/state.json`.
Commands that sai runs do not use it.

### What to know

- A file outside of this folder, such as one of the standard library, has a language server only after a definition or a reference has led there,
  until the page is loaded again.
  It shows no errors, and **f2** and **ctrl+.** do nothing in it.
- A language server in this folder is never used, such as one in `node_modules` or `.venv`.
- `cargo` finds more errors than `rust-analyzer` itself, but only looks at saved files.
  It builds in a folder of its own below `target`, so it needs more space on the disk.
- `clangd` needs a `compile_commands.json` to find references in files that are not open.
  `cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` writes one.
  It keeps its index in `.cache`, so add that to `.gitignore`.
  After closed files have changed, also by a rename, **f2** and **shift+f12** can miss places in them until you press **Stop** and **Start**.
- What sai changes on disk reaches the servers after about a second while the page is visible, except for files that git ignores and those in submodules.
- `tsc` loads no types from the network.
  When a package has none, install them, such as `npm install -D @types/lodash`.
- `ty` and `tsc` start again when the packages of the Python environment or of `node_modules` change.
- A server ends 10 minutes after its last file was closed.
  `rust-analyzer` can need several GB of memory in a large project.
- The log of each one is in `~/.sai/logs`, such as `language-ty-sai.log` for the folder `sai`, or `language-ty-sai-apps-one.log` for its part `apps/one`.

## Changes

The changes show what git says about this folder.
For a folder without a repository, see the end of this section.

- A click on a file shows it before and after its change.
  When there are fewer than 900 pixels for them, both are in one column, so hide sai to see them side by side.
  At the left edge of the scroll bar, red marks show deleted lines and green ones show new lines.
  The marks at the right edge show errors and warnings in the text after the change.
- You can edit the text after the change and save it, as in the editor.
  The button **Revert** at a change takes back this one, and **ctrl+z** undoes that.
  Staged and deleted files, links and submodules can only be read.
- The buttons of a file, of a folder with all changes in it, and of a whole list are there when the pointer is on its row.
  **Stage** takes the file into the next commit, and **Unstage** takes it out again.
  When a staged file changes again, it is in both lists, and "Changes" has only what is new.
- **Discard** brings a file back to its staged version, or to that of the last commit, and moves an untracked one to the trash.
  There is no question before, and what was changed in a file that git has is gone.
  The trash is on the computer with `sai serve`: `~/.local/share/Trash/files` on Linux, or `.Trash-<user ID>/files` at the top of another drive.
  Before the first commit, it deletes nothing.
  A conflict, a submodule and another repository stay as they are,
  and so does a deleted file when something else is at its place now.
  A file such as `.env` stays too when a `.gitignore` that comes back ignores it again.
- A file that sai has changed in another way since the list was shown stays as it is, and the page says so.
- **Undo** at the latest commit removes the commit, keeps its changes staged, and puts its message below your draft.
  A merge cannot be undone here, and nothing can while a merge or a rebase is not finished.
- A conflict has a `!`.
  Solve it in the file or let sai do it, then stage the file.
- A click on a commit below the changes shows its files, and a click on one of them shows it before and after this commit.
  A merge is compared with its first parent.
  `○` marks a commit that is not pushed.

The button below the message does what comes next:

| Button | What it does |
| --- | --- |
| **Commit** | Commits what is staged. |
| **Commit all** | Nothing is staged: stages all changes of the list and commits them, with the text that the files have at this moment. When the kind of a change is another one by now, or something outside of this folder is staged, it does nothing and says so. |
| **Publish branch** | Creates the branch in the remote repository, and leaves your new commits for the next push. When the remote repository has none of the commits, or the branch was deleted there, all are pushed at once. |
| **Push ↑2** | Pushes your 2 commits. |
| **Pull ↓1** | Runs `git pull` with your settings. |
| **Sync ↓1 ↑2** | Pulls and then pushes, but only when the pull has worked. |

When sai has switched to another branch since the page has shown it, the button does nothing and says so.

The line at the bottom has the same for the remote repository behind the branch, also while there are changes.
When nothing is known to be new, its button asks the remote repository.

Without a setting such as `git config pull.rebase false`, git refuses a pull when both sides have new commits.
A pull does not start when it would replace a file that git ignores, such as `.env`.

| Letter | Meaning |
| --- | --- |
| `M` | Modified |
| `A` | Added |
| `U` | Untracked |
| `D` | Deleted |
| `R` | Renamed |
| `C` | Copied |
| `T` | Another type of file, such as a link |
| `!` | Conflict |

A commit runs the hooks of the repository, and a push, a pull and a fetch use your credentials.
None of them can ask for a password, so set up a credential helper or an SSH agent.
Only for a signed commit, `gpg` can ask for the passphrase on the computer with `sai serve`.
Each is stopped after 10 minutes, and when `sai serve` ends.

When this folder is only a part of a repository, changes outside of it are not shown.
A commit takes them too when they are staged.

### Without a git repository

The changes then count from the state that the folder had when the page was opened there first.
sai keeps this state in `~/.sai/changes`, with a copy of the files, and writes nothing into the folder.

- **Accept** at a file or a folder and **Accept all** make the present state the new start.
  **Discard** and **Revert** go back to the last accepted state.
- **Create repository** runs `git init`, and then everything works as in any repository.
  All files are untracked in it, so it does not show any more what had changed before.
- The changes leave out what a `.gitignore` names, folders such as `.venv`, `node_modules`, `target` and `__pycache__`,
  repositories below this folder, and files that are larger than 5 MB or cannot be read.
- With more than 1 GB of files, the largest size is 1 MB or 100 KB, and a line says so.
  With more than 100,000 files, there are no changes until a `.gitignore` in this folder names enough of them.
- A folder that was moved or renamed starts anew.
  When `sai serve` starts, it deletes the states of folders that have a repository now or are gone for 60 days.

## Branches

The line at the bottom has the current branch, and what git has not finished, such as `main · merging`.
A click on it opens the list of branches.

- The local ones come first, with those that were used last at the top.
  Those behind them have the name of a remote repository, and get a local branch when you switch to them.
- Type to filter, and press **enter** to switch.
- For a name that does not exist, the last entry creates it from the current commit.
- **Fetch** next to the field asks the remote repository for new branches and commits.
- git refuses a switch that would overwrite something, also an ignored file such as `.env`, and the list shows what it says.
- When no branch is checked out and the latest commit is on none, create one for it before you switch.
- Unsaved text stays, as with any change on disk.

To delete, rename or merge a branch, ask sai or use git.

## From another computer

With SSH, start `sai serve` on the other computer, run this on yours, and open the address that `sai serve` has printed:

```bash
ssh -L 7240:127.0.0.1:7240 user@computer
```

With Tailscale, run `tailscale serve 7240` next to `sai serve`.
Open the address that it prints, with `/#token=` and the token of `sai serve` at its end.

With `--host`, other computers reach the server directly.
With `--host 0.0.0.0`, it listens on all addresses of this computer, so replace `0.0.0.0` in the printed address by its name.
The connection is not encrypted, so anyone who can read it gets the token.
Use it only in a network that encrypts itself, such as with the address of this computer in Tailscale.
Browsers do not let sai and the programs in a terminal copy to the clipboard in such a page.

## On a phone

Open the address as in "From another computer", and tap the name of the agent at the top to go on with the one of your computer.

- The page shows only **Chat** and **Terminal**.
  **Code** and the list of folders are there again on a wider screen.
- A tap is a click, such as on **Allow** or on a hint with a key.
  A swipe up or down scrolls what is under the finger, or moves the selection of a list, and never chooses anything.
- The keyboard opens only with a tap where you can type: on an input box of sai, the filter of a list, a field of a form, or anywhere in a terminal.
  All other taps and the row of keys leave it as it is, and opening **Terminal** or a new terminal does not open it.
  Its **enter** is the one of a keyboard: it sends your message, and it confirms the selected choice when a question or a list is open.
- The row below sai and a terminal has **esc**, **tab**, **ctrl** and the arrow keys.
  **ctrl** counts for the next key: tap it and type `o` for **ctrl+o**, or tap it and **↑** for **ctrl+↑**.
- The terminal takes the size of the device in use.
  When the computer was used last, the first tap in the terminal only brings back the size of the phone.

## Build it yourself

`cargo install` gives a sai whose `sai serve` has no page.
To have it, build the page with [Node](https://nodejs.org) 22.18 or later and then sai:

```bash
git clone https://github.com/steveimm/sai && cd sai
(cd web && npm ci --ignore-scripts && npm run build)
cargo install --locked --path .
```
