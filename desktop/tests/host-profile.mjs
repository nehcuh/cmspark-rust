// Real stdio SDK fixture for execution::profile::tests::live_sdks, with a
// throwaway working directory and injected test token. No credentials or tools.
// In rust/desktop after nvm use, run:
// CMSPARK_FIXTURE_NODE="$(command -v node)" cargo test --locked --features standalone --bin cmspark-native -- execution::profile::tests::live_sdks --ignored
import { createRequire } from "node:module"
import { Readable, Writable } from "node:stream"
import { pathToFileURL } from "node:url"
const req = createRequire(new URL("../../../companion/package.json", import.meta.url))
let turn = 0
if (process.env.FIXTURE_TOKEN !== "sdk-test-only-1095" || process.env.CARGO_HOME) process.exit(1)
switch (process.argv[2]) {
  case "mcp": {
    const { Server } = req("@modelcontextprotocol/sdk/server/index.js")
    const { StdioServerTransport } = req("@modelcontextprotocol/sdk/server/stdio.js")
    const { ListToolsRequestSchema, CallToolRequestSchema } = req("@modelcontextprotocol/sdk/types.js")
    const server = new Server({ name: "local-test", version: "1" }, { capabilities: { tools: {} } })
    server.setRequestHandler(ListToolsRequestSchema, async () => ({
      tools: [{ name: "lookup", inputSchema: { type: "object" } }],
    }))
    server.setRequestHandler(CallToolRequestSchema, async ({ params }) => {
      if (params.name !== "lookup") throw Error("unexpected tool")
      return { content: [{ type: "text", text: `mcp-verified-${++turn}` }] }
    })
    await server.connect(new StdioServerTransport())
    break
  }
  case "acp": {
    const { AgentSideConnection, ndJsonStream } = await import(pathToFileURL(req.resolve("@agentclientprotocol/sdk")))
    const stream = ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin))
    const server = new AgentSideConnection(conn => ({
      async initialize() { return { protocolVersion: 1, agentCapabilities: {} } },
      async newSession() {
        if (turn !== 0) throw Error("unexpected replacement")
        return { sessionId: "owned" }
      },
      async prompt({ sessionId }) {
        if (sessionId !== "owned") throw Error("wrong session")
        await conn.sessionUpdate({
          sessionId, update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: `acp-verified-${++turn}` } },
        })
        return { stopReason: "end_turn" }
      },
    }), stream)
    await server.closed
    break
  }
  default: process.exit(1)
}
