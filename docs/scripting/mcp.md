# Connecting AI agents (MCP)

racs-explorer can be an MCP server: Claude Code and other MCP clients on the same computer then see the camera, the shown
image and the log of the running application, and can run Lua scripts in it. The server is off by default.

## Turn it on

- In **Settings → AI**: "Enable AI features" and "Run an MCP server for AI agents", or
- with `racs-explorer --mcp` (port 8790) or `racs-explorer --mcp 9000`.

The status bar then shows **MCP**. Click it for the address, the connected client and its last call.

## Claude Code

1. Click **MCP** in the status bar, then **Copy Claude Code command**.
2. Run the command in a terminal:

   ```sh
   claude mcp add --transport http racs-explorer http://127.0.0.1:8790/mcp --header "Authorization: Bearer <token>"
   ```

3. Start Claude Code in the same folder; `/mcp` shows the connection.

The token is new at every start of racs-explorer. Remove the old entry first then: `claude mcp remove racs-explorer`.

## Other clients

Any client that supports MCP over streamable HTTP works:

| Setting | Value |
|---|---|
| URL | `http://127.0.0.1:8790/mcp` |
| Header | `Authorization: Bearer <token>` (**Copy token**) |
| Protocol | 2026-07-28, 2025-11-25 or 2025-06-18 |

Many read a configuration file like this one:

```json
{
  "mcpServers": {
    "racs-explorer": {
      "type": "http",
      "url": "http://127.0.0.1:8790/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

## What agents may do

- Looking at things (state, features, statistics, log, screenshot) needs no approval, nor does stopping one of the
  client's own background scripts (`stop_script`).
- You see every Lua script (`run_lua`) before it runs and approve or deny it. Permissions such as changing camera features
  are asked for while it runs. What you always allow your own scripts does not count for agents.
- `create_plugin` proposes keeping code as a plugin. It opens the **Save as Plugin** form with the agent's name,
  description and permissions; nothing is installed until you click **Install** there (see "Saving code as a
  plugin" in `guide.md`). Not available with `--headless`.
- The scripting documentation and the examples are available as resources.
- **Disconnect all** stops the clients' scripts and creates a new token. **Turn off** stops the server.

A client that gives up waiting does not take its script back: the question stays open, and the script runs if you approve it.

The ⚡ auto-approve switch of the in-app AI chat does not apply to MCP clients: their code is always shown first.

## Without a window

With `--headless` nobody can approve anything, so you decide in advance. You also choose the token (at least 16 characters):

```sh
export RACS_EXPLORER_MCP_TOKEN=$(openssl rand -hex 32)
racs-explorer --headless --mcp --mcp-auto-approve-readonly 192.168.1.10     # look only
racs-explorer --headless --mcp --mcp-grant camera-write 192.168.1.10        # also run any Lua code, without approval
```

`--mcp-grant` takes the same permissions as `--grant`; what it does not list is denied. `--grant` itself is only for the
script of the command line. Without `--script` or `--plugin` the application runs until you end the process.

## Problems

| Answer | Reason |
|---|---|
| 401 | The token is missing or old. |
| 403 | The request comes from a website (`Origin`). |
| 404 | The session has ended; the client has to connect again. Or the path is not `/mcp`. |

"MCP: error" in the status bar means that the server could not start, mostly because another program (or a second
racs-explorer) uses the port. Point at it for details.
