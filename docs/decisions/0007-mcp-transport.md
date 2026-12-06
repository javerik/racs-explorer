# ADR 0007 — MCP server on tiny_http, two protocol generations

Status: accepted (2026-12-03, issue #26)

External AI agents use the application through an MCP server on `127.0.0.1` (streamable HTTP, one endpoint `/mcp`).

**HTTP server: `tiny_http`.** It is small, blocking and needs no async runtime, which the MCP SDK crates do. The protocol
part that is needed (tools and resources) is a few hundred lines in `crates/rx-agent/src/mcp/`: `Mcp` answers messages and
knows no HTTP server, `McpServer` is the transport. Every request has its own thread, because tool calls wait for the user.
Connections are closed after each response: `tiny_http` keeps open ones after the server stopped and would never answer
them.

**Both protocol generations.** Revision 2026-07-28 removed `initialize` and sessions; requests describe their client in
`_meta`. Clients of 2025-06-18 and 2025-11-25 still open a session. Both use the same endpoint and tools, and what a
request contains decides how it is answered. 2025-03-26 is not offered, because it requires batches.

**Slow calls** (over a second) are answered as an event stream with comments every ten seconds, so that clients do not give
up while the user reads the code. The server sends nothing on its own; `GET` is refused.

**Access.** Every request needs the bearer token, which is random and new at every start, and after "Disconnect all".
Requests from websites are refused by their `Origin`. Without a window nobody could copy the token, so `--headless` takes it
from the environment variable `RACS_EXPLORER_MCP_TOKEN`; it is never printed or logged.
