import test from "node:test"
import assert from "node:assert/strict"
import { nativeMcpSelection } from "../src/sidepanel/components/useMcpChange"
import type { McpServerMeta } from "../src/sidepanel/types"

const base = {
  activeThreadId: "one",
  mcpSelectionMode: "manual" as const,
  activeMcpServerIds: ["A","http","removed","paused"],
  mcpServers: [
    {name:"A",transport:"stdio",enabled:true},
    {name:"B",transport:"stdio",enabled:true},
    {name:"http",transport:"http",enabled:true},
    {name:"paused",transport:"stdio",enabled:false},
  ] as McpServerMeta[],
}

test("native MCP selects only usable shared programs, with an exact previous thread scope",()=>{
  for (const name of ["removed","paused","http","missing"]) assert.equal(nativeMcpSelection(base,name),undefined)
  assert.equal(nativeMcpSelection({...base,activeThreadId:null},"A"),undefined)
  assert.deepEqual(nativeMcpSelection(base,"B"), {
    type:"mcp.set_selection", thread_id:"one",
    expected_mcp_scope:{mode:"manual",selected:["A","http","removed","paused"]},
    mcp_selection_mode:"manual",active_mcp_server_ids:["A","B"],
  })
  assert.deepEqual(nativeMcpSelection(base,"A")?.active_mcp_server_ids,[])
  for (const mode of ["all","auto"] as const) {
    const selected=nativeMcpSelection({...base,mcpSelectionMode:mode},"B")!
    assert.equal(selected.expected_mcp_scope.mode,mode)
    assert.deepEqual(selected.active_mcp_server_ids,["B"],"old metadata must not re-activate other servers")
  }
})
