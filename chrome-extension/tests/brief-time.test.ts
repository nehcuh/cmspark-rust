import assert from "node:assert/strict"
import test from "node:test"
import { timeNotices } from "../src/sidepanel/utils/brief-time"
import type { Item } from "../src/sidepanel/utils/brief-delivery"

test("an uncited time stays separate from the evidence and never borrows another question's quote", () => {
  const item: Item = {
    status:"done", answer:{answer:"不能发布。\n改到周三。",quote:"周三不得发布。\n记录已归档。",sources:[[0],[1]]},
    check:null,elapsed_ms:0,error:"",
  }
  const source="周三不得发布。\r\n记录已归档。"
  const before=structuredClone(item)
  assert.match(timeNotices(item,source)[0], /第 2 问.*第 1 行.*周三不得发布/)
  assert.match(timeNotices(item,source+"\n周三提交。")[0], /有 2 处/)
  assert.deepEqual(item,before)
  item.answer!.sources=[[0],[0,1]]
  assert.deepEqual(timeNotices(item,source),[])
  item.answer!.answer="不能发布。\n改到 8:30。"
  assert.match(timeNotices(item,source+"\n18:30")[0], /未找到/)
  assert.deepEqual(timeNotices({...item,status:"withdrawn"},source),[])
})
