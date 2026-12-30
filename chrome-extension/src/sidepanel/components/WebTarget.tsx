import { useEffect, useState } from "react"
import { IconGlobe } from "../ui/icons"
import { tokens } from "../ui/tokens"

type Status = "idle" | "opening" | "running" | "retained" | "verification" | "handoff"

export function WebTarget({ thread,busy,opening,current,selected,select,matching,issue,canResume,afterRun }: {
  thread:string|null; busy:boolean; opening:boolean; current:boolean; selected:boolean
  select:(on:boolean)=>void; matching:boolean; issue?:string; canResume?:boolean; afterRun?:string|null
}) {
  const [status,setStatus] = useState<Status>("idle")
  const [handoff,setHandoff] = useState<{id:string;origin:string}>()
  const [token,setToken] = useState<string>()
  const [checking,setChecking] = useState(false)
  const [problem,setProblem] = useState("")
  useEffect(()=>{
    setHandoff(undefined)
    setProblem("")
    setToken(undefined)
    setStatus("idle")
  }, [thread])
  useEffect(()=>{
    if (!thread) return
    let active = true
    async function read() {
      const reply = await chrome.runtime.sendMessage({type:"browser.window.status",threadId:thread}).catch(()=>undefined)
      if (active) {
        if (status==="handoff" && reply?.state==="idle" && !checking && handoff) {
          setProblem("接手已结束。若尚未核对，可回到结果页发送「读取当前网页，核对结果」。")
        }
        setStatus(reply?.ok ? reply.state : "idle")
        setHandoff(reply?.ok ? reply.handoff : undefined)
        setToken(reply?.ok ? reply.token : undefined)
      }
    }
    void read()
    const id = busy || status !== "idle" ? setInterval(()=>void read(),1000) : undefined
    return ()=>{active=false; clearInterval(id)}
  },[thread,busy,status,checking,handoff?.id])
  async function takeover() {
    if (!thread || !token) return
    const reply=await chrome.runtime.sendMessage({type:"browser.window.takeover",threadId:thread,token,user_gesture:true}).catch(()=>undefined)
    setStatus(reply?.ok ? "handoff" : "idle")
    setProblem(reply?.ok ? "" : "窗口已变化，请在 Chrome 查看。")
  }
  async function verify() {
    if (!thread || !handoff || !canResume || busy || checking || matching) return
    setChecking(true)
    const reply=await chrome.runtime.sendMessage({type:"browser.window.handoff",threadId:thread,
      id:handoff.id,afterRun,user_gesture:true}).catch(()=>undefined)
    setChecking(false)
    setProblem(reply?.ok ? "" : reply?.error || "连接已变化，请先查看对话记录。")
    if (reply?.ok) {
      setStatus("idle")
      setHandoff(undefined)
    }
  }
  if (!selected && !problem && !matching && status==="idle" && (!opening && !current || busy)) return null
  return <div style={{background:tokens.bgMuted,color:tokens.textSecondary,
      fontSize:12,padding:"7px 10px",borderRadius:10,margin:"6px 10px",lineHeight:1.5}}>
    <div style={{display:"flex",gap:6,alignItems:"center",flexWrap:"wrap"}}>
      <IconGlobe size={15}/>
      {selected || (opening && !busy && !matching) ? <label style={{display:"flex",alignItems:"center",gap:4,cursor:"pointer"}}>
            <input type="checkbox" checked={selected} data-testid="browser-window" onChange={e=>select(e.target.checked)}/>
            本次用后台窗口
          </label>
        : current && !busy && !matching ? <span>请先核对当前标签页，发送时固定目标</span> : null}
      {matching && <span role="status">正在本机按问题与域名匹配资料…</span>}
      {status==="opening" && <span>正在打开独立窗口</span>}
      {status==="verification" && <span role="status">已暂停读取，网页可能需要本人登录或验证。</span>}
      {(status==="running" || status==="verification" || status==="retained") && <button type="button"
        style={{cursor:"pointer",background:tokens.accentSoft,color:tokens.accentText,border:0,
          padding:"4px 8px",borderRadius:8,fontWeight:600}} data-testid="task-takeover" onClick={()=>void takeover()}>
        {status==="running" ? "停止并接手" : status==="verification" ? "接手验证" : "查看任务窗口"}
      </button>}
      {status==="handoff" && handoff && <div style={{overflowWrap:"anywhere"}}>
        请亲自完成登录或验证。回到 {handoff.origin} 的结果页，3 分钟内在任务窗口侧栏核对。只读结果，不重复操作。
        <button type="button" data-testid="task-handoff"
          style={{background:tokens.accentSoft,color:tokens.accentText,border:0,padding:"4px 8px",borderRadius:8,fontWeight:600}}
          disabled={!canResume || busy || matching || checking} onClick={()=>void verify()}>
          {checking ? "正在核对页面…" : "验证完成，核对结果"}
        </button>
        {!busy && !canResume && <div>请先确认对话模型及网页权限。</div>}
      </div>}
      {problem && <div role="status">{problem} <button type="button" onClick={()=>setProblem("")}>关闭</button></div>}
    </div>
    {selected && <div>与日用窗口共享登录及站点数据。切入任务窗口会停止后续操作。</div>}
    {selected && issue && <div role="status" style={{color:tokens.text}}>{issue}</div>}
  </div>
}
