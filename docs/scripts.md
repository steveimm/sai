# Command line and scripts

All options of the `sai` command, and how to use sai without its interface.

```bash
sai                        # new session
sai "fix the failing test" # new session with a prompt
sai -c                     # continue the latest session of this folder
sai --resume               # choose a session
sai -p "explain main.rs"   # print the answer and exit
sai update                 # install the latest version
```

| Option | Meaning |
| --- | --- |
| `-c`, `--continue` | Continue the latest session of this folder. |
| `-r`, `--resume [id]` | Choose a session to continue, or continue the given one. |
| `-m`, `--model <name>` | Use this model, as `provider/model` or only its ID. |
| `-p`, `--print <prompt>` | Print the answer and exit, without the interface. |
| `--permissions <mode>` | Use this mode for one run: `yolo`, `manual` or `auto`. |
| `-h`, `--help` | Show the options. |
| `-V`, `--version` | Show the version. |

## sai -p

```bash
git diff | sai -p "Write a commit message for this diff."
sai -p "/review src/main.rs" < /dev/null
sai -c -p "And now the tests." < /dev/null
```

- The final answer goes to standard output when the run is done. Warnings and errors go to standard error. Tool calls are not shown.
- Standard input is added to the prompt and read to its end. In a script without input, add `< /dev/null`.
- The exit code is 0 when the model has answered. It is 1 after an error or when the answer was cut by the output limit, and 130 after **ctrl+c**.
- A model that makes the same call 12 times in a row does not get further, so the run ends with an error.
- The run is saved as a session, so `-c` continues it, also in the interface.
- A call that needs approval is refused, see [permissions.md](permissions.md).
- sai waits for its subagents. Background tasks are not available.

## Update

`sai update` installs the latest release over the running program.
When you have built sai from source, run `cargo install` again instead.
`CHANGELOG.md` next to this file lists what changed.
