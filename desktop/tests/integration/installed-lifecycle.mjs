// Loopback fixture for a real installed desktop. Only synthetic labels are logged.
// Use model "fixture" at http://127.0.0.1:19734/v1. Type a request number to
// finish a held turn, "status" to inspect open requests, or "quit" to stop.
// With no pending requests, "compare" checks a four-stage white-birch trial.
// It rejects the first summary with a fabricated quote and expects only a
// replacement summary, including both original reviews, even after a restart.
import http from "node:http"
import { createInterface } from "node:readline"

const pending = new Map()
let count = 0
let stage = null
const stages = ["基线", "独立意见甲", "独立意见乙", "无效汇总", "补做汇总"]
const server = http.createServer(async (req, res) => {
  res.setHeader("Content-Type", "application/json; charset=utf-8")
  if (req.method === "GET" && req.url === "/v1/models") {
    res.end(JSON.stringify({ object: "list", data: [{ id: "fixture", object: "model", owned_by: "local" }] }))
    return
  }
  if (req.method !== "POST" || req.url !== "/v1/chat/completions") return res.writeHead(404).end()
  try {
    req.setEncoding("utf8")
    let body = ""
    for await (const chunk of req) {
      body += chunk
      if (body.length > 4 * 1024 * 1024) return res.writeHead(413).end()
    }
    const { model, messages, stream, tools } = JSON.parse(body)
    if (model !== "fixture" || !Array.isArray(messages)) return res.writeHead(400).end()
    const input = messages.findLast(m => m.role === "user")?.content
    const text = Array.isArray(input) ? input.map(p => p.text ?? "").join("") : input
    const label = /^(并发甲|并发乙|崩溃甲|崩溃乙|重启续问|松柏计划42|白桦演练73)$/.exec(text?.trim())?.[0]
    let packet
    try { packet = JSON.parse(text) } catch {}
    let inputs = packet?.materials
    if (!inputs && typeof packet?.goal === "string") {
      try { inputs = JSON.parse(packet.goal)?.materials } catch {}
    }
    const quote = ["松柏计划42", "白桦演练73"].filter(q => JSON.stringify(messages).includes(q))
    const scoped = inputs?.length === 1 && quote.length === 1 && inputs[0]?.text?.includes(quote[0]) && !tools?.length
    const delivery = Array.isArray(inputs)
    let answer = label ? label + "已完成" : "本机应答"
    if (delivery) {
      answer = scoped ? JSON.stringify({ items: [{ source: 1, quote: quote[0], text: "材料核对完成" }] }) : "材料范围不符"
      if (!scoped) process.exitCode = 1
    }
    const id = ++count
    const compare = stage !== null
    if (compare) {
      const reviews = packet?.reports
      const withRole = stage === 1 || stage === 2
      const summary = stage >= 3
      const valid = scoped && quote[0] === "白桦演练73" && typeof packet?.task === "string" &&
        !!packet.role === withRole && (summary
          ? Array.isArray(reviews) && reviews.length === 2 &&
            reviews.every((r, i) => r.length === 1 && r[0].text === stages[i + 1] && r[0].quote === quote[0])
          : reviews === undefined)
      if (!valid) {
        console.error("UNEXPECTED STAGE", id, stage)
        process.exitCode = 1
        return res.writeHead(400).end()
      }
      answer = JSON.stringify({ items: [{ source: 1, quote: stage === 3 ? "不存在的引文" : quote[0], text: stages[stage] }] })
    }
    const action = compare ? stages[stage] : delivery ? (scoped ? quote[0] + "起草" : "范围异常") : label ?? "其他"
    console.log("START", id, action, stream ? "stream" : "json")
    const delta = (content, finish_reason) => "data: " + JSON.stringify({
      choices: [{ index: 0, delta: { content }, finish_reason }]
    }) + "\n\n"
    if (stream) res.writeHead(200, { "Content-Type": "text/event-stream" })
    const finish = () => {
      pending.delete(id)
      res.end(stream ? delta(answer, "stop") + "data: [DONE]\n\n" :
        JSON.stringify({ choices: [{ index: 0, message: { role: "assistant", content: answer }, finish_reason: "stop" }] }))
      console.log("FINISH", id)
    }
    if (compare) {
      if (++stage === stages.length) stage = null
      return finish()
    }
    if (!delivery && !/^(并发|崩溃)/.test(label ?? "")) return finish()
    pending.set(id, finish)
    res.once("close", () => {
      if (pending.delete(id)) console.log("INTERRUPTED", id)
    })
    if (stream && !delivery) res.write(delta(label + "的前半段。", null))
  } catch { res.writeHead(400).end() }
})
server.listen(19734, "127.0.0.1", () => console.log("READY http://127.0.0.1:19734/v1"))
const cli = createInterface({ input: process.stdin })
cli.on("line", line => {
  if (line.trim() === "quit") return cli.close()
  if (line.trim() === "compare" && !pending.size && stage === null) stage = 0
  pending.get(Number(line))?.()
  console.log("TOTAL", count, "OPEN", [...pending.keys()], "NEXT", stages[stage] ?? "-")
})
cli.on("close", () => {
  if (stage !== null) process.exitCode = 1
  server.close()
  server.closeAllConnections()
})
