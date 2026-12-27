# Command line and scripts

All options of the `sai` command, and how to use sai without its interface.

```bash
sai                        # new session
sai "fix the failing test" # new session with a prompt
sai -c                     # continue the latest session of this folder
sai --resume               # choose a session
sai -p "explain main.rs"   # print the answer and exit
sai update                 # install the latest version
sai mcp                    # show how to install, update, remove and list MCP servers
sai skill                  # the same for skills
sai serve                  # show sai in the browser, see web.md
```

| Option | Meaning |
| --- | --- |
| `-c`, `--continue` | Continue the latest session of this folder. |
| `-r`, `--resume [session]` | Choose a session to continue, or continue the one with this ID or name. |
| `-m`, `--model <name>` | Use this model, as `provider/model` or only its ID or name. |
| `-p`, `--print` | Print the answer and exit, without the interface. |
| `--permissions <mode>` | Use this mode for one run: `yolo`, `manual` or `auto`. |
| `-h`, `--help` | Show the options. |
| `-V`, `--version` | Show the version. |

## sai -p

```bash
git diff | sai -p "Write a commit message for this diff."
sai -p "/skill:review src/main.rs" < /dev/null
sai -c -p "And now the tests." < /dev/null
```

- The final answer goes to standard output when the run is done.
  Warnings and errors go to standard error.
  Tool calls are not shown.
- Put `--` before a prompt that starts with `-`, such as `sai -p -- "- fix the list"`.
- Standard input is added to the prompt and read to its end.
  In a script without input, add `< /dev/null`.
- The exit code is 0 when the model has answered.
  It is 1 after an error or when the answer was cut by the output limit, and 130 after **ctrl+c**.
- The run is saved as a session, so `-c` continues it, also in the interface.
- A call that needs approval is rejected, see [permissions.md](permissions.md).
- sai waits for its subagents, except paused ones.
  Background tasks and [memory](memory.md) are not available.

## sai mcp and sai skill

`sai mcp` changes MCP servers, see [mcp.md](mcp.md), and `sai skill` changes skills, see [skills.md](skills.md).

- They ask no questions and need no model.
- The result goes to standard output, and errors go to standard error with the exit code 1.
- `mcp` and `skill` are commands only when `install`, `update`, `remove`, `list`, `--help` or nothing follows.
  Everything else is a prompt, such as `sai mcp servers do not start`.
  Put a prompt in quotes when it starts like a command, such as `sai "skill list is empty"`.

## Update

`sai update` installs the latest release over the running program.
Restart `sai serve` after that, because a running one keeps the old version.
When you have built sai from source, run `cargo install` again instead.
