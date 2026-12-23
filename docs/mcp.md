# MCP servers

How to add an MCP server, choose its tools, and find out why it does not work.

## Add a server

MCP servers are in `mcp.json` files:

| File | Servers for |
| --- | --- |
| `~/.sai/mcp.json` | You, in every folder. |
| `.sai/mcp.json` in the folder of a project | Everyone who works in this project or its subfolders with sai. |

Create the file when there is none, and add to `mcpServers` when there is one:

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

The first one is a program that sai starts itself, and the second one is a server over HTTP.
Then open `/mcp`, which reads the files again and starts what is new, without a restart.
The agent cannot open it, so it asks you to after it has added a server.
A new server also starts with the next session, after `/cd` and in `sai -p`.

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
| `disabled` | `true` keeps the entry and does not start the server. |

`${NAME}` is replaced by the environment variable in `command`, `args`, `env`, `cwd`, `url` and `headers`.
When it is not set, the server does not start.
The variable must be exported in the shell that starts sai.
Use it for keys, above all in a project whose files others can read.

This is the format of many other programs, so an entry below `mcpServers` in the documentation of a server works as it is.
Fields that sai does not know, such as `type`, are ignored.

sai has no login in the browser, so a server that needs OAuth works only with a token in `headers`.
The older transport with a separate SSE address, `"type": "sse"`, is not supported.

## Which servers run

sai looks for these files in this order, as for skills:

1. `.sai/mcp.json` and `.agents/mcp.json` of the working directory, then of every folder above it.
2. `~/.sai/mcp.json` and `~/.agents/mcp.json`.

The servers of all files run together.
When two files define a server with the same name, the first one is used.
So `"github": { "disabled": true }` in a project turns off your own server there.

The servers belong to the folder of the session.
After `/cd` and `/resume`, and when `/mcp` reads the files again, servers with the same entry in the same file keep running in the folder in which they started.
The others stop and new ones start.

## Tools

The tools of a server are named `mcp__<server>__<tool>`.
The model finds and loads those that it needs with `tool_search`, and they stay loaded in the session.
A result longer than 20 KB is cut in the middle, and the whole text is saved in the folder of the session.
A call ends with an error after 10 minutes.

In the permission modes manual and auto, every call of an MCP tool needs approval, see [permissions.md](permissions.md).

## Find a problem

- `/mcp` shows the state of each server and the file that it comes from. **enter** shows its tools or the whole error, and **r** reads the files again and connects a failed one.
  A file that is not valid JSON or a wrong entry is a failed row there, and all other servers still start.
  The model cannot use dim tools, because `tools` leaves them out or a parameter has a name that model servers do not accept.
- `sai -p "Say hello." < /dev/null` works without the interface and uses the servers of the working directory.
  It prints which servers do not work and which tools of the list in `tools` are left out, each with the reason.
- `~/.sai/logs/mcp-<name>.log` has what the server wrote to standard error since its last start.
- A server gets up to 60 seconds to start, for example to download a package.
  After 10 seconds, sai says that it is still starting. Requests wait no longer than that for a server with `"exposure": "direct"`.
