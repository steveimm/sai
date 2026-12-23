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
| `command` | Program to start. A server has either `command` or `url`. |
| `args` | List of arguments. There is no shell, so put each one into its own string. |
| `env` | More environment variables, such as `{ API_TOKEN = "${API_TOKEN}" }`. |
| `cwd` | Folder to start in. Left out, it is the folder in which sai was started. |
| `url` | Address of a server that uses Streamable HTTP. |
| `headers` | HTTP headers, such as the key. |
| `tools` | Only these tools. Left out, the model gets all of them. |
| `disabled` | `true` keeps the entry and does not start the server. |

`${NAME}` is replaced by the environment variable.
sai has no login in the browser, so a server that needs OAuth works only with a token in `headers`.
The older transport with a separate SSE address is not supported.

Restart sai after a change, with `sai -c` to continue the session.

## Tools

The tools of a server are named `mcp__<server>__<tool>`.
The definition of every tool is part of every request, so list the `tools` you need when a server has many.
A result longer than 20000 characters is cut, and the whole text is saved in the folder of the session.

In the permission modes manual and auto, every call of an MCP tool needs approval, see [permissions.md](permissions.md).

## Find a problem

- `/mcp` shows the state of each server. **enter** shows its tools and **r** connects a failed one again.
- `sai -p "Say hello." < /dev/null` prints which servers are not available and why.
- `~/.sai/logs/mcp-<name>.log` has what the server wrote to standard error.
- A server gets up to 60 seconds to start, for example to download a package. The first request waits 10 seconds for it. Its tools are added when it is ready.
