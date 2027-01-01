// Offline handshake only. The upgrade fixture copies this file into its own
// empty temporary directory. No tool calls, task text, credentials or model.
const lines = require("node:readline").createInterface({ input: process.stdin })
lines.once("line", line => {
  const { id, jsonrpc, method } = JSON.parse(line)
  if (jsonrpc !== "2.0" || method !== "initialize" || !Number.isInteger(id)) {
    throw Error("Expected an ACP initialize request")
  }
  switch (process.argv[2]) {
    case "version":
      process.stdout.write(JSON.stringify({ jsonrpc, id, result: { protocolVersion: 2 } }) + "\n")
      break
    case "silent":
      // Leave stdin open and let the real desktop deadline expire.
      break
    default:
      throw Error("Choose version or silent")
  }
})
