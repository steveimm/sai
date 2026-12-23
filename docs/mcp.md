# MCP servers

How to add an MCP server, choose its tools, and find out why it does not work.

## Add a server

A server that sai starts itself:

```toml
[mcp.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]
```

A server over HTTP:

```toml
[mcp.github]
url = "https://api.githubcopilot.com/mcp/"
headers = { Authorization = "Bearer ${GITHUB_TOKEN}" }
tools = ["search_code", "get_file_contents"]
```

| Option | Meaning |
| --- | --- |
| `command` | Program to start, from `PATH` or with its path. A server has either `command` or `url`. |
| `args` | List of arguments. There is no shell, so put each one into its own string and write `~` as a full path. |
| `env` | More environment variables. The server also gets those of sai. Example: `{ API_TOKEN = "${API_TOKEN}" }`. |
| `cwd` | Folder to start in. Left out, it is the folder in which sai was started. |
| `url` | Address of a server that uses Streamable HTTP. |
| `headers` | HTTP headers, such as the key. |
| `tools` | Only these tools, with the names that the server uses. Left out, the model gets all of them. |
| `disabled` | `true` keeps the entry and does not start the server. |

`${NAME}` is replaced by the environment variable in all of these except `tools`.
When it is not set, the server does not start.

Many servers document a JSON entry below `mcpServers` for other programs.
`command`, `args`, `env`, `url` and `headers` mean the same here.
Leave out other fields such as `type`, because sai does not start with an unknown option.

sai has no login in the browser, so a server that needs OAuth works only with a token in `headers`.
The older transport with a separate SSE address is not supported.

Restart sai after a change, with `sai -c` to continue the session.

## Tools

The tools of a server are named `mcp__<server>__<tool>`.
The definition of every tool is part of every request, so list the `tools` you need when a server has many.
A result longer than 20 KB is cut in the middle, and the whole text is saved in the folder of the session.
A call ends with an error after 10 minutes.

In the permission modes manual and auto, every call of an MCP tool needs approval, see [permissions.md](permissions.md).

## Find a problem

- `/mcp` shows the state of each server. **enter** shows its tools or the whole error, and **r** connects a failed one again.
  Dim tools are not given to the model, because `tools` leaves them out or a parameter has a name that model servers do not accept.
- `sai -p "List your MCP tools." < /dev/null` works without the interface and reads the changed config.
  It prints which servers are not available and why, and the model names the tools it has.
- `~/.sai/logs/mcp-<name>.log` has what the server wrote to standard error since its last start.
- A server gets up to 60 seconds to start, for example to download a package.
  Requests wait for it only in the first 10 seconds after sai starts. Later, its tools are added when it is ready.
  `sai -p` does not say that a server is still starting, so run it again when tools are missing.
