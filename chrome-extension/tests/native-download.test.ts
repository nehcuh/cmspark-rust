import assert from "node:assert/strict"
import test from "node:test"
import vm from "node:vm"
import { discardDownloads, nativeDownload } from "../src/background/native-download"

test("direct downloads bind source, actual MIME, safe table cells and ticket to the reviewed link", async()=>{
  const previous=(globalThis as any).chrome
  const originalTimer=globalThis.setTimeout
  const origin="https://fixture.invalid"
  const scope={native:true,current:()=>true,navigationKey:"tab-key"}
  const tab={id:1,windowId:7,status:"complete",active:true,url:origin+"/index"}
  let requested=0,downloads=0,body="",mime="",href="",raw="",changed=false
  class Anchor {
    innerText="Save"
    get href(){return href}
    getAttribute(){return raw}
    hasAttribute(key:string){return key==="download"}
    checkVisibility(){return true}
    getBoundingClientRect(){return {x:10,y:10,width:40,height:20,left:10,top:10,right:50,bottom:30}}
    contains(element:unknown){return element===this}
  }
  const anchor=new Anchor()
  const window:any={frames:[]}
  window.top=window
  const ctx={window,location:new URL(tab.url),innerWidth:640,innerHeight:400,navigator:{},
    document:{contentType:"text/html",readyState:"complete",visibilityState:"visible",links:[anchor],elementFromPoint:()=>anchor},
    HTMLAnchorElement:Anchor,Blob,AbortSignal,TextDecoder,URL:{createObjectURL:()=>"blob:"+origin+"/synthetic"},
    setTimeout(){},
    async fetch(url:string, options:any){
      requested++
      assert.equal(url,href)
      assert.equal(options.method,"GET")
      assert.equal(options.credentials,"omit")
      assert.equal(options.referrerPolicy,"no-referrer")
      assert.equal(options.redirect,"error")
      assert.equal(options.mode,"same-origin")
      if(changed)href=origin+"/elsewhere"
      const data=new TextEncoder().encode(body)
      return {url,status:200,headers:new Headers({"Content-Type":mime,"Content-Length":String(data.length)}),
        body:{cancel(){}},arrayBuffer:async()=>data.buffer}
    }}
  ;(globalThis as any).chrome={tabs:{get:()=>tab},windows:{getLastFocused:()=>({type:"normal",id:7})},
    debugger:{sendCommand(){}},downloads:{download(){downloads++;return -1},search(){throw Error("no history")}},
    scripting:{executeScript:async({func,args,world}:any)=>{
      assert.equal(world,"ISOLATED")
      const result=await vm.runInNewContext("("+func.toString()+")(arg)",{...ctx,arg:args?.[0]})
      return [{frameId:0,documentId:"only-document",result}]
    }}}
  const fetchFile=(filenameHint:string,sourceDirectory:unknown="docs")=>nativeDownload(scope,"browser_download",
    {tabId:1,text:"Save",filenameHint,sourceDirectory},async()=>true)
  try {
    // This test owns no browser tabs. Release prune timers with the fixture.
    ;(globalThis as any).setTimeout=(fn:()=>void,ms:number)=>(originalTimer(fn,ms) as any).unref()
    for(const dir of ["","/docs","docs/","../docs","%2F","inbox",null,["docs"]])
      assert.equal((await fetchFile("data.csv",dir)).success,false)
    for(const name of ["con.json","lpt4.md","notes.exe.txt","notes.md?query","../file.csv","a.json#hash"])
      assert.equal((await fetchFile(name)).success,false)
    assert.equal(requested,0)
    for(const [name,type,valid,rejected] of [
      ["data.json","application/json",'{"data":"中文"}',["a","1","null",'{"name":"\\u003cscript>"}','{"invalid":}']],
      ["manual.md","text/markdown","# 标题\n- 列表",["[external](url)","![image](embedded)","<iframe>","---\nheader"]],
      ["table.csv","text/csv","label,value\r\n文本,123\r\n",["a,=1+2","label,+ref","a,\t@ref","a,  -text","a,b;=2","a,\"=3\"","a,b\nc","a,＝1"]],
      ["readme.txt","text/plain","ordinary",["<script>","a\0b","a".repeat(262145)]],
    ] as const){
      mime=type
      body=valid
      raw="/docs/"+name
      href=origin+raw
      const before=requested
      raw="/unsafe/.."+raw
      assert.equal((await fetchFile(name)).success,false)
      assert.equal(requested,before)
      raw="/docs/"+name
      const accepted:any=await fetchFile(name)
      assert.ok(accepted.success)
      assert.equal(accepted.data.sourceDirectory,"docs")
      const {ticket,bytes}=accepted.data
      assert.equal((await nativeDownload(scope,"browser_download",
        {tabId:1,filenameHint:name,sourceDirectory:"files",native_download:ticket,bytes},async()=>true)).success,false)
      mime="text/html"
      assert.equal((await fetchFile(name)).success,false)
      mime=type
      for(body of rejected)assert.equal((await fetchFile(name)).success,false)
      changed=true
      body=valid
      assert.equal((await fetchFile(name)).success,false)
      changed=false
    }
    assert.equal(downloads,0)
  } finally {
    discardDownloads()
    globalThis.setTimeout=originalTimer
    ;(globalThis as any).chrome=previous
  }
})
