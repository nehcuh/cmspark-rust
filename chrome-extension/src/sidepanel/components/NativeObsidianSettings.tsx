import { useEffect, useRef, useState } from "react"
import { tokens } from "../ui/tokens"

type VaultView = {
  path: string | null
  revision: string
  profile: { files_sampled: number; limited: boolean } | null
  index_count: number
  template_count: number
}

export function NativeObsidianSettings({active,connected}:{active:boolean;connected:boolean}) {
  const [view,setView]=useState<VaultView|null>(null)
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState("")
  const sequence=useRef(0)
  const request=async(type:string,revision?:string)=>{
    const key=++sequence.current
    setBusy(true)
    setError("")
    try{
      const reply=await chrome.runtime.sendMessage({type,...(revision?{revision,user_gesture:true}:{})})
      if(key!==sequence.current)return
      if(reply?.ok!==true||reply.native!==true||typeof reply.revision!=="string"){
        setError(reply?.error||"未确认笔记库状态，请刷新。")
      }else setView(reply)
    }catch{
      if(key===sequence.current)setError("未能联系桌面版。")
    }finally{
      if(key===sequence.current)setBusy(false)
    }
  }
  useEffect(()=>{
    setView(null)
    setError("")
    setBusy(false)
    if(active&&connected)void request("obsidian.status")
    return ()=>{sequence.current++}
  },[active,connected])
  const blocked=!connected||busy||!view
  const button={border:"1px solid "+tokens.border,borderRadius:tokens.radiusSm,
    color:tokens.text,background:tokens.accentSoft,padding:"6px 10px",fontSize:12}
  return <section aria-label="笔记库与 Markdown 导出" style={{display:"grid",gap:10}}>
    <strong>笔记库与 Markdown 导出</strong>
    <div style={{fontSize:12,lineHeight:1.65,color:tokens.textSecondary}}>
      从消息或对话菜单导出 Markdown。桌面确认后，浏览器下载对话正文，不含思考过程或附件原件。摘要需在桌面允许本机模型。无需选择笔记库也能导出。
    </div>
    <div style={{overflowWrap:"anywhere"}}>{!connected?"请先连接桌面版":view?.path||"尚未选择笔记库"}</div>
    <div style={{display:"flex",flexWrap:"wrap",gap:6}}>
      <button type="button" style={button} disabled={blocked} onClick={()=>void request("obsidian.pick_vault_folder",view?.revision)}>选择文件夹</button>
      <button type="button" style={button} disabled={blocked||!view?.path} onClick={()=>void request("obsidian.refresh_profile",view?.revision)}>分析笔记库</button>
      <button type="button" style={button} disabled={blocked||!view?.path} onClick={()=>void request("obsidian.forget",view?.revision)}>移除档案</button>
      <button type="button" style={button} disabled={!connected||busy} onClick={()=>void request("obsidian.status")}>刷新状态</button>
    </div>
    <div style={{fontSize:12,lineHeight:1.65,color:tokens.textSecondary}}>
      仅在桌面确认后抽样分析本机笔记的标题、标签、链接和模板小节。索引保存在本机，用于后续导出。不会向模型发送笔记正文，也不会写入笔记库。这里的操作在桌面确认后直接生效。
    </div>
    {view?.profile && <div style={{fontSize:12}}>已分析 {view.profile.files_sampled} 篇，索引 {view.index_count} 篇，模板 {view.template_count} 个。{view.profile.limited?"已跳过不支持的内容或超出上限的文档。":""}</div>}
    {busy&&<div role="status">正在等待桌面处理…</div>}
    {error&&<div role="alert" style={{color:tokens.danger}}>{error}</div>}
  </section>
}
