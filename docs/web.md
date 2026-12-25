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
| **alt+w** | Close the selected tab of the middle. |

While sai has the focus, it gets every key, except **ctrl+alt+b** and those with **ctrl+shift**.

Firefox uses **ctrl+w**, **ctrl+t** and **ctrl+n** itself.
To use them in sai, and **ctrl+w** to close a tab of the middle, open `about:keyboard` and clear them there.
This counts for all pages.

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
