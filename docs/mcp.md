# MCP servers

How to add an MCP server, choose its tools, and find out why it does not work.

## Add a server

```bash
sai mcp install files npx -y @modelcontextprotocol/server-filesystem .
sai mcp install --header 'Authorization: Bearer ${GITHUB_TOKEN}' github https://api.githubcopilot.com/mcp/
```

Then run `/reload` in a sai that is open.
The agent cannot run it, so it asks you to after it has added a server.

| Command | Meaning |
| --- | --- |
| `sai mcp install <name> <url>` | Add a server with an address. |
| `sai mcp install <name> <command> [args]...` | Add a server that sai starts. |
| `sai mcp update <name> ...` | Change what you give, with the same arguments and options. Everything else in the entry stays, but a change from a command to an address or back removes the fields that no longer fit. |
| `sai mcp remove <name>` | Remove a server. |
| `sai mcp list` | Show the servers for this folder and their files, without the values of `env` and `headers`. It starts none. |

`--project` changes the file of the project in this folder instead of your own.
`--env NAME=VALUE`, `--header "Name: value"` and `--description <text>` set the fields that are described below.
Repeat `--env` and `--header` for more than one.

Put the options in front of the name, because everything after the command belongs to the command.
Put a value with `${NAME}` in single quotes, or the shell replaces it and the key itself is in the file.

## mcp.json

MCP servers are in `mcp.json` files:

| File | Servers for |
| --- | --- |
| `~/.sai/mcp.json` | You, in every folder. |
| `.sai/mcp.json` in the folder of a project | Everyone who works in this project or its subfolders with sai. |

`sai mcp` changes these files, and you can write them yourself.
The fields `cwd`, `exposure`, `tools` and `disabled` can only be set there.

```json
{
  "mcpServers": {
    "files": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
    },
    "github": {
      "url": "https://api.githubcopilot.com/mcp/",
      "headers": { "Authorization": "Bearer ${GITHUB_TOKEN}" },
      "description": "Issues, pull requests and code on GitHub."
    }
  }
}
```

Opening a folder with an `mcp.json` starts its programs without a question, so look at the file of a project that you do not trust first.

| Field | Meaning |
| --- | --- |
| `command` | Program to start, from `PATH` or with its path. A server has either `command` or `url`. |
| `args` | List of arguments. There is no shell, so put each one into its own string and write `~` as a full path. |
| `env` | More environment variables, with strings as values. The server also gets those of sai. Example: `{ "API_TOKEN": "${API_TOKEN}" }`. |
| `cwd` | Folder to start in. Left out, it is the project folder, which contains `.sai`. For your own servers it is the working directory in which they start. |
| `url` | Address of a server that uses Streamable HTTP. |
| `headers` | HTTP headers, such as the key. |
| `description` | What the server offers, in a sentence. It helps the model to find the tools. |
| `exposure` | `"direct"` puts all tools into every request, for a server with a few tools that you need all the time. Left out or `"deferred"`, the model loads the tools that it needs. |
| `tools` | Only these tools can be used, with the names that the server uses. Left out, all of them can. |
| `disabled` | `true` keeps the entry and does not start the server, until you turn it on in `/mcp`. |

`${NAME}` is replaced by the environment variable in `command`, `args`, `env`, `cwd`, `url` and `headers`.
When it is not set, the server does not start.
The variable comes from the shell that starts sai or from `[env]` in `config.toml`, see [configuration.md](configuration.md).
Use it for keys, above all in a project whose files others can read.

An entry below `mcpServers` in the documentation of a server works as it is.
A server that needs OAuth works only with a token in `headers`, and `"type": "sse"` is not supported.

## Which servers run

sai looks for these files in this order, as for skills:

1. `.sai/mcp.json` and `.agents/mcp.json` of the working directory, then of every folder above it.
2. `~/.sai/mcp.json` and `~/.agents/mcp.json`.

A shared folder with the sticky bit, such as `/tmp`, is skipped.
The servers of all files run together.
When two files define a server with the same name, the first one is used.
So `"github": { "disabled": true }` in a project turns off your own server there.

## Turn a server off or on

Select it in `/mcp` and press **space**.
This stops or starts it at once.
The model learns of it with your next message, or with its next request while it works.
A server that works can be turned off only while no agent works.

The choice counts instead of `disabled` in the entry, also in later sessions and in `sai -p`.
It is for this entry in this file, so turning off a server of a project changes nothing in other projects.
The file itself stays as it is.
In `/mcp` and `sai mcp list`, `off` is your choice and `disabled` is that of the file.
An entry without `command` and `url` that is disabled cannot be turned on.

`sai mcp update` keeps the choice, and `sai mcp remove` and `sai mcp install` forget it.
A sai that is already open keeps the old choice until you change it there or start sai again.

## Tools

The tools of a server are named `mcp__<server>__<tool>`.
Characters other than English letters, digits, `-` and `_` become `_` there, and a short code keeps the names of such servers apart.
The model finds and loads those that it needs with `tool_search`, and they stay loaded in the session.
A result longer than 20 KB is cut in the middle, and the whole text is saved in the folder of the session.
A call ends with an error after 10 minutes.

In the permission modes manual and auto, every call of an MCP tool needs approval, see [permissions.md](permissions.md).

## Find a problem

- `/mcp` shows the state of each server and the file that it comes from.
  **enter** shows its tools or the whole error, **space** turns the selected server off or on,
  and **r** reads the files again and restarts it.
  A file that is not valid JSON or a wrong entry is a failed row there, and all other servers still start.
  The model cannot use dim tools, because `tools` leaves them out or a parameter has a name that model servers do not accept.
- `sai -p "Say hello." < /dev/null` works without the interface and uses the servers of the working directory.
  It prints which servers do not work and which tools of the list in `tools` are left out, each with the reason.
- When a server that you develop has other tools now, select it in `/mcp` and press **r**.
  `/reload` restarts only servers that have failed or ended, or whose entry has changed.
- `~/.sai/logs/mcp-<name>.log` has what the server wrote to standard error since its last start.
  When several sai run, such as `sai -p` next to an open one, it has only the output of the server that started last.
- A server gets up to 60 seconds to start, for example to download a package.
  After 10 seconds, sai says that it is still starting.
  Requests wait no longer than that for a server with `"exposure": "direct"`.
