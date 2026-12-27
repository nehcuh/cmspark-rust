// Local model for the installed app. Use fixture at 127.0.0.1:19733/v1.
// No user input is printed. Use isolated test data only.
import http from "node:http"
import { createInterface } from "node:readline"

const pending = new Map()
let count = 0
let failures = 0
const server = http.createServer(async (req, res) => {
  if (req.method === "GET" && req.url === "/v1/models")
    return res.end(JSON.stringify({data:[{id:"fixture", object:"model",owned_by:"local"}]}))
  if (req.method !== "POST" || req.url !== "/v1/chat/completions") return res.writeHead(404).end()
  try {
    let data = ""
    req.setEncoding("utf8")
    for await (const chunk of req) {
      data += chunk
      if (data.length > 4 * 1024 * 1024) throw Error()
    }
    const { model, messages, tools, stream } = JSON.parse(data)
    if (model !== "fixture") throw Error()
    const text = messages.findLast(m => m.role === "user").content
    const question = typeof text === "string" ? text : text.map(x=>x.text??"").join("")
    const id = ++count
    const hasSearch = !!tools?.some(t=>t.function.name==="web_search")
    const label = ["春季开会","并发等候","断线重答","核查春季","转入保留","春季复盘","归档测试","最后一问"].find(t=>question.includes(t))??"一般"
    console.log("MODEL",id,label,"search",hasSearch,"messages",messages.length)
    if (/勿发草稿|附件乙仅移除|neverforward-b|移除乙\.txt/.test(data)) {
      console.log("FAIL unrelated draft or removed file")
      process.exitCode=1
      return res.writeHead(400).end()
    }
    if (label==="转入保留") {
      if (!data.includes("keep-a-471") || !data.includes("保留甲.txt") || tools?.length) {
        console.log("FAIL wrong file selection")
        process.exitCode=1
        return res.writeHead(400).end()
      }
      console.log("PASS only retained attachment, no tools")
    }
    const delta = (content,finish_reason) => "data: "+JSON.stringify({choices:[{index:0,delta:{content},finish_reason}]})+"\n\n"
    const hold = label==="并发等候" || label==="断线重答" && !failures++
    if (label==="核查春季" && hasSearch) {
      console.log("EXPECTED public failure",id)
      return res.writeHead(400).end(JSON.stringify({error:{message:"测试查证暂不可用"}}))
    }
    let answer = label==="春季开会" ? "第一份记录，青竹航线安排在周三。请确认出发日。" :
      label==="春季复盘" ? "第二份记录，青竹航线改期到周五。" :
      label==="最后一问" ? Array.from({length:20},(_,i)=>"第 "+(i+1)+" 项后续安排已核对。").join("\n\n") : "本机应答完成 "+id
    if(stream) res.writeHead(200,{"Content-Type":"text/event-stream"})
    const finish = () => {
      pending.delete(id)
      res.end(stream?delta(answer,"stop")+"data: [DONE]\n\n":JSON.stringify({choices:[{message:{role:"assistant",content:answer},finish_reason:"stop"}]}))
      console.log("DONE",id)
    }
    if(!hold)return finish()
    pending.set(id,finish)
    res.once("close",()=>{if(pending.delete(id)) console.log("INTERRUPTED",id)})
    if(stream)res.write(delta("已收到前半段。",null))
  } catch { res.writeHead(400).end() }
})
server.listen(19733,"127.0.0.1",()=>console.log("READY fixture"))
const cli=createInterface({input:process.stdin})
cli.on("line",s=>{
  if(s.trim()==="quit")return cli.close()
  pending.get(Number(s.trim()))?.()
  console.log("TOTAL",count,"OPEN",Array.from(pending.keys()))
})
cli.on("close",()=>{for(const f of pending.values())f();server.close()})
