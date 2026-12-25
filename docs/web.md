# sai in the browser

How to use sai in a browser next to the files of a project, also from another computer, and its keys.

```bash
sai serve                  # show sai for this folder in the browser
sai serve --port 7241      # listen on another port than 7240
sai serve --host 10.0.0.5  # listen on another address than 127.0.0.1, see below
```

Open the address that it prints.
It has a token, which is a new one after each start, and whoever has it can run commands on this computer.
**ctrl+c** ends the server, and sai with it.

- The page shows the same interface as sai in a terminal, with its [keys and commands](interface.md).
- sai goes on when you close the page.
  All tabs with this address show the same sai, in the size of the tab that you have used last.
  In a tab of another size, the first click only turns to it.
- After `/quit`, **enter** starts sai again, with a new session.
- sai keeps the light or dark colors that the browser had at its start.
- `serve` is a command only when nothing but options follow.
  Everything else is a prompt, such as `sai serve the page`.

## Page

- **Code** has a strip of icons, the pane on the left, the middle, and sai on the right.
  **Chat** has only sai.
  The last icon switches between them.
- A click on the icon of the open view closes the pane on the left.
- Drag the borders between the panes, or select one with **tab** and move it with **←** and **→**.
- The icon of sai has a `●` when sai has finished or needs an answer while you do not see it.

| Key | Action |
| --- | --- |
| **ctrl+shift+e** | Show the files. |
| **ctrl+shift+f** | Show the search. |
| **ctrl+shift+g** | Show the changes. |
| **ctrl+b** | Show or hide the pane on the left. |
| **ctrl+alt+b** | Show or hide sai. |
| **ctrl+s** | Save the selected file. |
| **alt+w** | Close the selected tab of the middle. |
| **ctrl+enter** | In the message of the changes: commit. |
| **f7**, **shift+f7** | Go to the next or the previous change of the selected file. |

While sai has the focus, it gets every key, except **ctrl+alt+b** and those with **ctrl+shift**.

Firefox uses **ctrl+w**, **ctrl+t** and **ctrl+n** itself.
To use them in sai, and **ctrl+w** to close a tab of the middle, open `about:keyboard` and clear them there.
This counts for all pages.

## Files

- A click on a file shows it in a tab with an italic name, which the next click on a file takes again.
  It becomes a normal tab when you edit the file, double-click the file or the tab, or open the file with **enter**.
- A right click has **New file**, **New folder**, **Rename** and **Delete**.
  The name of a new one can have a `/`, which creates the folders too.
  A deleted file cannot be brought back here, and a folder is deleted with its content.
- Files that git ignores are dim, and `.git` is not shown.
- The page opens and changes only files in this folder.
  A link that leads out of it can only be renamed or deleted.

| Key | Action |
| --- | --- |
| **↑**, **↓**, **home**, **end** | Go to another file. |
| **→**, **←** | Open or close a folder, or go into it or out of it. |
| **enter** | Open the file and go to the editor. |
| **f2** | Rename. |
| **delete** | Delete, after a question. |

## Editor

- A `●` in a tab marks unsaved text.
  It is still there after the page is loaded again, unless a line above the text says that there is no room.
  It belongs to this tab of the browser: another one shows the version on disk, and closing the tab loses it, after a question.
- When sai or another program changes a file without unsaved text, the editor shows the new version, and **ctrl+z** goes back.
- When it changes one with unsaved text, a line says so, and the file cannot be saved at first.
  **Compare** shows both versions, and **Save** overwrites the one on disk after that.
  **Load** takes the version on disk, for the whole file or for one place.
- Files that are not UTF-8, binary or larger than 5 MB cannot be opened.

| Key | Action |
| --- | --- |
| **ctrl+f** | Search and replace in the file. |
| **ctrl+alt+g** | Go to a line. |
| **ctrl+z**, **ctrl+y** | Undo and redo. |
| **ctrl+d** | Select the next place with the same text too. |
| **ctrl+click**, **ctrl+alt+↑**, **ctrl+alt+↓** | Add a cursor. |
| **ctrl+/** | Turn the lines into a comment, or back. |
| **alt+↑**, **alt+↓** | Move the lines. |

## Changes

The changes show what git says about this folder.

- A click on a file shows it before and after its change.
  Below 900 pixels, both are in one column, so hide sai to see them side by side.
  A click on "unchanged lines" shows these lines.
- The buttons of a file, and those of a whole list, are there when the pointer is on its row.
  **Stage** takes the file into the next commit, and **Unstage** takes it out again.
  When a staged file changes again, it is in both lists, and "Changes" has only what is new.
- **Discard** brings a file back to its staged version, or to that of the last commit, and deletes an untracked one.
  There is no question before and no way back.
  A conflict, a submodule and another repository stay as they are,
  and so does a deleted file when something else is at its place now.
- After the list has moved, its buttons do nothing for half a second.
  A file that sai has changed in another way since the list was shown stays as it is, and the page says so.
- **Undo** at the latest commit removes the commit, keeps its changes staged, and puts its message below your draft.
  A merge cannot be undone here, and nothing can while a merge or a rebase is not finished.
- `○` marks a commit that is not pushed.
  **Push** shows how many there are, and creates the branch in the remote repository when it is not there yet.
- A conflict has a `!`.
  Solve it in the file or let sai do it, then stage the file.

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

A commit runs the hooks of the repository, and a push uses your credentials.
Neither can ask for a password, so set up a credential helper or an SSH agent.
Both are stopped after 10 minutes.

When this folder is only a part of a repository, changes outside of it are not shown.
A commit takes them too when they are staged.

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
Browsers do not let such a page copy to the clipboard.

## Build it yourself

`cargo install` gives a sai whose `sai serve` has no page.
To have it, build the page with [Node](https://nodejs.org) 22.18 or later and then sai:

```bash
git clone https://github.com/steveimm/sai && cd sai
(cd web && npm ci --ignore-scripts && npm run build)
cargo install --locked --path .
```
