import { useEffect, useState } from "react"
import { IconGlobe } from "../ui/icons"
import { tokens } from "../ui/tokens"

type Status = "idle" | "opening" | "running" | "retained"

export function WebTarget({ thread,busy,opening,current,selected,select,matching }: {
  thread:string; busy:boolean; opening:boolean; current:boolean; selected:boolean
  select:(on:boolean)=>void; matching:boolean
}) {
  const [status,setStatus] = useState<Status>("idle")
  const [problem,setProblem] = useState(false)
  useEffect(()=>{
    let active = true
    async function read() {
      const reply = await chrome.runtime.sendMessage({type:"browser.window.status",threadId:thread}).catch(()=>undefined)
      if (active) setStatus(reply?.ok ? reply.state : "idle")
    }
    void read()
    const id = busy || status !== "idle" ? setInterval(()=>void read(),1000) : undefined
    return ()=>{active=false; clearInterval(id)}
  },[thread,busy,status])
  async function takeover() {
    const reply=await chrome.runtime.sendMessage({type:"browser.window.takeover",threadId:thread,user_gesture:true}).catch(()=>undefined)
    setStatus("idle")
    setProblem(!reply?.ok)
  }
  if (!problem && !matching && status==="idle" && (!opening && !current || busy)) return null
  return <div style={{background:tokens.bgMuted,color:tokens.textSecondary,
      fontSize:12,padding:"7px 10px",borderRadius:10,margin:"6px 10px",lineHeight:1.5}}>
    <div style={{display:"flex",gap:6,alignItems:"center",flexWrap:"wrap"}}>
      <IconGlobe size={15}/>
      {matching ? <span role="status">正在本机按问题与域名匹配资料…</span>
        : opening && !busy ? <label>
            <input type="checkbox" checked={selected} data-testid="browser-window" onChange={e=>select(e.target.checked)}/>
            本次在独立任务窗口打开
          </label>
        : current && !busy ? <span>请先核对当前标签页，发送时固定目标</span> : null}
      {status==="opening" && <span>正在打开独立窗口</span>}
      {(status==="running" || status==="retained") && <button type="button"
        style={{cursor:"pointer",background:tokens.accentSoft,color:tokens.accentText,border:0,
          padding:"4px 8px",borderRadius:8,fontWeight:600}} data-testid="task-takeover" onClick={()=>void takeover()}>
        {status==="running" ? "停止并接手" : "查看任务窗口"}
      </button>}
      {problem && <button type="button" onClick={()=>setProblem(false)}>窗口已变化，请在 Chrome 查看 · 关闭</button>}
    </div>
    {selected && <div>与日用窗口共享登录及站点数据。切入任务窗口会停止后续操作。</div>}
  </div>
}
