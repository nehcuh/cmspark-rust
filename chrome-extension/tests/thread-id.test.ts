import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { ThreadIdButton } from "../src/sidepanel/components/ThreadIdButton"
import { filterThreadsByQuery, formatThreadIdBadge, groupThreadsByCalendar, partitionThreadQuery, threadListQuery, filterConversationEnum } from "../src/sidepanel/utils/thread-timeline"

const id = "Abcd1234ef567890abcde100"

test("a short public ID remains searchable even with repeated titles and a 30-row recent list", () => {
  const older = { id, alias: "项目" }
  const sibling = { id: "Abcd1234ef567890abcde101", alias: "项目" }
  const titles = Array.from({ length: 35 }, (_, i) => ({ id: "task_" + i, alias: id }))
  const rows = [...titles, older, sibling]
  const recent = (q: string) => filterThreadsByQuery(rows, q).slice(0, 30)
  assert.equal(formatThreadIdBadge(id), "#Abcd1234")
  assert.equal(formatThreadIdBadge("short"), "#short")
  assert.equal(formatThreadIdBadge(""), "")
  for (const query of ["#ABCD1234", "  abcd1234  ", "AbCd", "#a"]) {
    assert.deepEqual(recent(query).slice(0, 2), [older, sibling])
  }
  assert.equal(recent(sibling.id.toUpperCase())[0], sibling)
  assert.equal(recent("#" + id.toLowerCase())[0], older)
  assert.equal(filterThreadsByQuery([older], "abc").length, 0)
  assert.equal(filterThreadsByQuery([older], "#1234").length, 0)
  assert.equal(filterThreadsByQuery([{ id: "ab" }], "AB").length, 1)
  const otherCase = { id: id.toLowerCase(), alias: "项目" }
  assert.deepEqual(filterThreadsByQuery([otherCase, older], "#" + id), [older, otherCase])
  assert.equal(recent("")[0], titles[0])
})

test("history keeps direct IDs ahead of newer calendar groups and never duplicates text references", () => {
  const now = new Date(2026, 10, 3, 12)
  const recent = { id: "recent", alias: "#" + id, created_at: now.toISOString() }
  const note = { id: "note", digest: { tldr: id }, created_at: now.toISOString() }
  const older = { id, alias: id, created_at: "2025-10-01T12:00:00.000Z" }
  const collision = { id: id.toLowerCase(), created_at: now.toISOString() }
  const rows = [recent, note, collision, older]
  for (const key of [id, "#" + id]) {
    const { idMatches, remaining } = partitionThreadQuery(rows, key)
    assert.deepEqual(idMatches, [older, collision])
    assert.deepEqual(groupThreadsByCalendar(remaining, now).today, [recent, note])
    assert.deepEqual(remaining, [recent, note])
  }
  assert.deepEqual(partitionThreadQuery(rows, "#"), { idMatches: [], remaining: rows })
})

test("a lone marker leaves workers folded and multiple prefix hits sort by actual activity", () => {
  const rows = [
    { id: "same-old", created_at: "2026-11-01", updated_at: "2026-12-02" },
    { id: "same-new", created_at: "2026-10-01", last_message_at: "2026-12-01" },
    { id: "child", agent_role: "worker", parent_thread_id: "same-old" },
  ]
  const bare = threadListQuery("  #  ")
  assert.equal(bare, "")
  assert.deepEqual(filterConversationEnum(rows, { query: bare }), rows.slice(0, 2))
  assert.deepEqual(partitionThreadQuery(rows, "#SAME"), { idMatches: [rows[1], rows[0]], remaining: [] })
  assert.deepEqual(partitionThreadQuery(rows, "#same-old"), { idMatches: [rows[0]], remaining: [] })
})

test("ID search preserves the supplied scope, text, tags, summary and parent title", () => {
  const outside = { id: "parent", alias: "父任务" }
  const worker = { id: "child", agent_role: "worker", parent_thread_id: outside.id, worker_role_label: "策划" }
  const normal = { id, alias: "新标题", user_tags: ["Alpha"], first_user_preview: "这是一条历史消息", digest: { tldr: "摘要", bullets: ["最重要的结论"] } }
  const all = [outside, worker, normal]
  const scoped = [worker, normal]
  const query = (q: string) => filterThreadsByQuery(scoped, q, new Map(all.map(t => [t.id, t])))
  for (const term of ["#Alpha", "新标题", "历史消息", "摘要", "结论", "#abcd1234"]) {
    assert.deepEqual(query(term), [normal])
  }
  assert.deepEqual(query("父任务"), [worker])
  assert.deepEqual(query("策划"), [worker])
  assert.deepEqual(query("#parent"), [])
})

test("the ID action copies the unmodified full ID without opening the conversation and exposes failure", async () => {
  const render = (id: string) => renderToStaticMarkup(React.createElement(ThreadIdButton, { id }))
  assert.match(render(id), />#Abcd1234</)
  assert.ok(render(id).includes(`aria-label="复制完整对话 ID ${id}"`))
  assert.equal(render(""), "")

  const react = React as any
  const { useState, useEffect } = react
  const navigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  let copied = "", stopped = 0, allow = true, receipt: { ok: boolean } | null = null
  try {
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: {
      async writeText(text: string) {
        if (!allow) throw new Error("denied")
        copied = text
      },
    } } })
    react.useState = () => [receipt, (value: { ok: boolean }) => { receipt = value }]
    react.useEffect = () => {}
    const click = () => ThreadIdButton({ id })!.props.onClick({ stopPropagation() { stopped++ } })
    await click()
    assert.equal(copied, id)
    assert.match(render(id), />已复制</)
    allow = false
    await click()
    assert.match(render(id), />复制失败</)
    assert.equal(stopped, 2)
  } finally {
    react.useState = useState
    react.useEffect = useEffect
    if (navigator) Object.defineProperty(globalThis, "navigator", navigator)
    else Reflect.deleteProperty(globalThis, "navigator")
  }
})
