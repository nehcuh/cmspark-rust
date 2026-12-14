import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { pairingCodeKind } from "../src/background/ws-client"
import { PairingCode } from "../src/sidepanel/components/PairingCode"

const legacy = "ab".repeat(32)
const code = "cmspark-rust-v1." + legacy

test("the password field uses the same complete native and legacy grammar as the socket probe", () => {
  for (const text of [code, code + ".1024", code + ".23401", code + ".65535"]) assert.equal(pairingCodeKind(text), "native")
  assert.equal(pairingCodeKind(legacy), "legacy")
  for (const bad of [code.slice(0,-1), code + ".1023", code + ".65536", code + ".023401", code + "x", code + "\n", code + ".23401/", "other " + code, legacy + ".23401"]) {
    assert.equal(pairingCodeKind(bad), null)
  }
})

function fixture(place: "banner" | "settings", paired = false) {
  const saved = (globalThis as any).chrome
  const react = React as any
  const ref = react.useRef, state = react.useState, effect = react.useEffect
  const field = {value:""}
  const outgoing:any[] = [], effects:any[] = [], feedback:any[] = []
  const runtime = {sendMessage:(message:object,done:Function) => outgoing.push({message,done})}
  ;(globalThis as any).chrome = {runtime}
  react.useRef = (initial:unknown) => ({current:initial === null ? field : initial})
  react.useState = () => [undefined, (value:unknown) => feedback.push(value)]
  react.useEffect = (fn:Function) => effects.push(fn())
  try {
    const node:any = PairingCode({place,paired})
    const [input,button] = node.props.children[0].props.children.map((c:any) => c.props)
    const paste = (text:string) => {
      let prevented = false
      input.onPaste({stopPropagation(){},preventDefault(){prevented=true},
        clipboardData:{getData(type:string){assert.equal(type,"text/plain");return text}}})
      return prevented
    }
    const enter = (composing=false, repeat=false) => input.onKeyDown({
      key:"Enter", nativeEvent:{isComposing:composing},repeat,currentTarget:field,preventDefault(){},stopPropagation(){},
    })
    const restore = () => {for(const stop of effects)stop?.();(globalThis as any).chrome=saved}
    return {input,button,field,outgoing,feedback,paste,enter,restore}
  } finally {
    react.useRef=ref
    react.useState=state
    react.useEffect=effect
  }
}
test("switching an active connection requires confirmation before replacing the endpoint", () => {
  const f = fixture("settings", true)
  try {
    assert.equal(f.paste(code), false)
    assert.equal(f.outgoing.length, 0)
    f.field.value = code
    f.button.onClick()
    assert.equal(f.outgoing.length, 1)
    assert.equal(f.field.value, "")
  } finally { f.restore() }
})

for (const place of ["banner","settings"] as const) {
  test(place + " pastes only a complete native code once, never submits a prefix during typing or exposes diagnostics", () => {
    const f=fixture(place)
    try {
      assert.equal(f.input.type,"password")
      assert.equal(f.input.autoComplete,"off")
      assert.equal(f.input["data-testid"],"pairing-code-"+place)
      assert.equal(f.button["data-testid"],"pairing-submit-"+place)
      f.field.value=code
      f.input.onChange({currentTarget:f.field})
      assert.equal(f.paste(legacy),false)
      assert.equal(f.paste(code+".23401 trailing"),false)
      assert.equal(f.outgoing.length,0)
      const text=code+".23401"
      assert.equal(f.paste(" "+text+"\n"),true)
      assert.equal(f.field.value,"")
      assert.equal(f.paste(text),true)
      f.enter()
      f.button.onClick()
      assert.equal(f.outgoing.length,1)
      assert.deepEqual(f.outgoing[0].message,{type:"ws.setSecret",secret:text})
      f.outgoing[0].done({ok:false,error:text})
      assert.ok(!JSON.stringify(f.feedback).includes(legacy))
      f.field.value=legacy
      f.enter(true)
      f.enter(false,true)
      assert.equal(f.outgoing.length,1)
      f.enter()
      assert.equal(f.outgoing.length,2)
      assert.equal(f.field.value,"")
      f.outgoing[1].done({ok:true})
      f.field.value=legacy
      f.button.onClick()
      assert.equal(f.outgoing.length,3)
      assert.equal(f.field.value,"")
      f.outgoing[2].done({ok:false})
      f.field.value="bad"
      f.button.onClick()
      assert.equal(f.outgoing.length,3)
      assert.equal(f.field.value,"")
      f.field.value=code
    } finally {f.restore()}
    assert.equal(f.field.value,"")
  })
}
