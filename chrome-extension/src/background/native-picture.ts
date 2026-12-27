// No bytes in a confirmation, shared UI message, title, URL or disk cache.
// Only the top-level Cockpit that reviewed this particular ticket may consent.
import { isCockpitSender as cockpit } from "./cockpit-window"

type Scope = {
  current(): boolean
  navigationKey?: unknown
}
type Area = {
  x: number; y: number; width: number; height: number
  viewportWidth: number; viewportHeight: number
  top: number; left: number; source?: string
}
type Stage = {
  tabId: number; windowId:number; name:string; key:unknown; png:string
  expires:number; current:()=>boolean; confirmation?:string; document?:string; approved?:boolean
}
const staged = new Map<string,Stage>()
const unavailable = {success:false,error:"SITE_TARGET_UNAVAILABLE"}
function valid(ticket: string) {
  const entry = staged.get(ticket)
  if (entry && entry.current() && performance.now() < entry.expires) return entry
  staged.delete(ticket)
}
export function discardPictures(tabId?:number, windowId?:number) {
  for (const [id,stage] of staged) if ((tabId == null || tabId === stage.tabId) &&
    (windowId == null || stage.windowId===windowId)) staged.delete(id)
}

export async function readPicture(request:any, sender?:chrome.runtime.MessageSender) {
  if (!cockpit(sender) || request?.require_image_review !== true || !request.confirmation_id) return
  const stage = valid(request.native_preview)
  if (!stage || stage.approved || stage.tabId !== request.tab_id || stage.name !== request.tool_name ||
      !await active(stage.tabId,stage.windowId) || valid(request.native_preview) !== stage) return
  stage.confirmation = request.confirmation_id
  stage.document = sender?.documentId
  return {png:stage.png}
}

export function consentPicture(request:any, response:any, sender?:chrome.runtime.MessageSender) {
  if (!request?.native_preview) return true
  const ticket = request.native_preview
  if (response.approved === false && cockpit(sender)) {
    staged.delete(ticket)
    return true
  }
  const stage = valid(ticket)
  if (!stage || !cockpit(sender) || stage.document !== sender?.documentId ||
      stage.approved || response.approved !== true || response.image_reviewed !== true ||
      !stage.confirmation || response.confirmation_id !== stage.confirmation ||
      request.confirmation_id !== stage.confirmation ||
      !request.nonce_challenge || response.nonce_response !== request.nonce_challenge) return false
  stage.approved = true
  return true
}

export function reviewCapable(tab:chrome.tabs.Tab) {
  return !!tab.id && tab.active && tab.status==="complete" && !tab.discarded &&
    !tab.incognito && !tab.pendingUrl && !!tab.url && /^https:\/\/[^?#]+$/.test(tab.url) &&
    typeof chrome.scripting?.executeScript === "function" && typeof chrome.debugger?.sendCommand === "function"
}

export async function active(tabId:number, windowId?:number) {
  try {
    const [tab,win] = await Promise.all([chrome.tabs.get(tabId),chrome.windows.getLastFocused({windowTypes:["normal"]})])
    if (tab.id === tabId && reviewCapable(tab) && win.type==="normal" && win.state!=="minimized" &&
        win.id === tab.windowId && (windowId == null || windowId===win.id)) return tab
  } catch { /* no proof of the active tab */ }
}

// Executed only in the isolated world, with a restricted literal selector.
// Never read input values, add DOM markers, issue requests, or inspect frames.
function visibleArea(selector:string|null):Area|undefined {
  if (document.visibilityState !== "visible" || document.readyState !== "complete" ||
      document.contentType !== "text/html" || window !== window.top || window.frames.length ||
      !visualViewport || visualViewport.scale !== 1 || visualViewport.offsetTop || visualViewport.offsetLeft ||
      document.querySelector("input,textarea,[contenteditable],[role=textbox],iframe,frame,object,embed,video,audio,canvas,dialog")) return
  const nodes=document.getElementsByTagName("*")
  if (nodes.length>12000) return
  for (let i=0;i<nodes.length;i++) if (nodes[i].shadowRoot || nodes[i].localName.includes("-")) return
  const viewportWidth=window.innerWidth, viewportHeight=window.innerHeight
  const area={viewportWidth,viewportHeight,top:scrollY,left:scrollX}
  if (!selector) return {...area,x:0,y:0,width:viewportWidth,height:viewportHeight}
  const images=document.querySelectorAll(selector)
  const image=images[0]
  if (images.length !== 1 || !(image instanceof HTMLImageElement) || !image.complete || !image.naturalWidth ||
      !image.currentSrc || image.currentSrc.length>2048) return
  const src=new URL(image.currentSrc)
  if (src.origin!==location.origin || src.username || src.password || src.href!==src.origin+src.pathname ||
      /(?:captcha|verify|challenge|qrcode|otp|验证码|二维码)/i.test([src.pathname,image.id,image.className,image.alt].join(" "))) return
  const box=image.getBoundingClientRect()
  for(let n:Element|null=image; n; n=n.parentElement){
    const style=getComputedStyle(n)
    if(style.visibility!=="visible"||style.opacity!=="1"||style.transform!=="none"||style.filter!=="none"||
      style.clipPath!=="none"||style.mixBlendMode!=="normal") return
  }
  const x=Math.ceil(box.x),y=Math.ceil(box.y),width=Math.floor(box.right)-x,height=Math.floor(box.bottom)-y
  if(x<0 || y<0 || width<8 || height<8 || x+width>visualViewport.width || y+height>visualViewport.height) return
  for (const dx of [1,width/2,width-1]) for (const dy of [1,height/2,height-1]) {
    if(document.elementFromPoint(x+dx,y+dy)!==image) return
  }
  return {...area,x,y,width,height,source:image.currentSrc}
}

async function inspect(tabId:number, selector:string|null) {
  const frames=await chrome.scripting.executeScript({
    target:{tabId,frameIds:[0]},world:"ISOLATED",func:visibleArea,args:[selector],
  })
  const f=frames[0]
  if(frames.length!==1 || f.frameId!==0 || !f.documentId || !f.result) return
  return {id:f.documentId,area:f.result}
}

// Chrome's debugger notice animates into the top of the window on first
// attach. Wait for two quiet intervals before taking the one permitted frame.
// Accept only that vertical resize. Never follow a document change, scroll,
// moved image or a different tab, and never retry a capture.
async function stableArea(tabId:number, selector:string|null, current:()=>Promise<boolean>) {
  let before=await inspect(tabId,selector)
  if (!before || !await current()) return
  let quiet=0
  for (let attempt=0;attempt<5;attempt++) {
    await new Promise(resolve=>setTimeout(resolve,110))
    if (!await current()) return
    const next=await inspect(tabId,selector)
    if (!next || !await current() || next.id!==before.id) return
    const resized={...before.area,viewportHeight:next.area.viewportHeight}
    if (selector===null) resized.height=next.area.viewportHeight
    if (JSON.stringify(resized)!==JSON.stringify(next.area)) return
    quiet=next.area.viewportHeight===before.area.viewportHeight ? quiet+1 : 0
    if (quiet===2) return next
    before=next
  }
}

// Encode only the checked rectangle. Normalize pixels and strip any metadata
// before the user sees them. The exact same bytes go to the model if approved.
async function pixels(raw:string, area:Area) {
  if (!raw || raw.length>12*1024*1024) return
  const binary=atob(raw)
  const input=new Uint8Array(binary.length)
  for (let i=0;i<input.length;i++) input[i]=binary.charCodeAt(i)
  const bitmap=await createImageBitmap(new Blob([input],{type:"image/png"}))
  try {
    const sx=bitmap.width/area.viewportWidth, sy=bitmap.height/area.viewportHeight
    if (!(sx>0 && sy>0 && Math.abs(sx-sy)<0.02) || bitmap.width*bitmap.height>16777216) return
    const x=Math.ceil(area.x*sx),y=Math.ceil(area.y*sy)
    const w=Math.floor((area.x+area.width)*sx)-x,h=Math.floor((area.y+area.height)*sy)-y
    if (w<1 || h<1 || x+w>bitmap.width || y+h>bitmap.height) return
    for(let factor=Math.min(1,1600/Math.max(w,h));;factor*=0.75) {
      const width=Math.floor(w*factor),height=Math.floor(h*factor)
      if (width<1 || height<1) return
      const canvas=new OffscreenCanvas(width,height)
      const ctx=canvas.getContext("2d",{alpha:false})
      if (!ctx) return
      ctx.drawImage(bitmap,x,y,w,h,0,0,width,height)
      const blob=await canvas.convertToBlob({type:"image/png"})
      if (blob.size<=200*1024) {
        const bytes=new Uint8Array(await blob.arrayBuffer())
        const digest=await crypto.subtle.digest("SHA-256",bytes)
        const sha256=Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,"0")).join("")
        let out=""
        for(let i=0;i<bytes.length;i+=8192) out+=String.fromCharCode(...bytes.subarray(i,i+8192))
        return {png:btoa(out),width,height,sha256}
      }
      if(Math.max(width,height)<=640) return
    }
  } finally {bitmap.close()}
}

export async function nativePicture(scope:Scope,name:string,params:Record<string,any>,
    matches:()=>Promise<boolean>, attach:()=>Promise<void>) {
  const tabId=params.tabId, ticket=params.native_preview
  const validTarget=async (windowId?:number) => {
    if (!scope.current()) return
    const tab=await active(tabId,windowId)
    if(tab && await matches() && scope.current()) return tab
  }
  try {
    if (Object.hasOwn(params,"native_preview")) {
      if(typeof ticket!=="string" || Object.keys(params).length!==2) return unavailable
      const stage=valid(ticket)
      if(!stage?.approved || stage.tabId!==tabId || stage.name!==name || stage.key!==scope.navigationKey ||
          !await validTarget(stage.windowId) || valid(ticket)!==stage) return unavailable
      staged.delete(ticket)
      return {success:true,data:{tabId,ticket,png:stage.png}}
    }
    const selector=name==="analyze_image"?params.selector:null
    if (selector===null ? (name!=="screenshot" || Object.keys(params).length!==1)
      : (Object.keys(params).length!==2 || typeof selector!=="string" ||
        !/^img([.#][a-zA-Z_][a-zA-Z0-9_-]{0,63})?$/.test(selector))) return unavailable
    const tab=await validTarget()
    if (!tab) return unavailable
    await attach()
    const before=await stableArea(tabId,selector,async()=>!!await validTarget(tab.windowId))
    if(!before || !await validTarget(tab.windowId)) return unavailable
    // No captureVisibleTab fallback. That API can capture a different page
    // when a user switches tabs between the focused-window check and capture.
    const result=await chrome.debugger.sendCommand({tabId},"Page.captureScreenshot",
      {format:"png",captureBeyondViewport:false,fromSurface:true}) as {data?:string}
    if(!result?.data || !await validTarget(tab.windowId)) return unavailable
    const after=await inspect(tabId,selector)
    if(!after || JSON.stringify(before)!==JSON.stringify(after)) return unavailable
    const frame=await pixels(result.data,before.area)
    if(!frame || !await validTarget(tab.windowId) || staged.size>=8) return unavailable
    const id=crypto.randomUUID()
    const {png,...info}=frame
    staged.set(id,{tabId,windowId:tab.windowId,name,key:scope.navigationKey,png,
      expires:performance.now()+60_000,current:scope.current})
    setTimeout(()=>staged.delete(id),60_000)
    return {success:true,data:{tabId,ticket:id,...info}}
  } catch { return unavailable }
}
