import test from "node:test"
import assert from "node:assert/strict"
import vm from "node:vm"
import { browserSiteTarget } from "../src/background/browser-site-target"
import { readPageHtml, readPageText, visiblePageStructure } from "../src/background/page-read-tools"
import { PageSanitizer } from "../src/background/page-sanitizer"

test("page read result carries the actual channel, sanitized content and stable target", async () => {
  for (const channel of ["cdp", "isolated", "main"] as const) {
    const document = { body: { innerText: "Release PROD-1" }, querySelector: (selector: string) => {
      assert.equal(selector, "#release")
      return { outerHTML: '<section onclick="alert(1)">Release PROD-1<script>secret()</script></section>' }
    } }
    const deps = {
      tab: async () => ({ url: "https://user:secret@example.test/release?token=private#tab", title: "Release" }),
      evaluate: async (_id: number, expression: string, _html: unknown, report: (value: typeof channel) => void) => {
        report(channel)
        return { result: { value: vm.runInNewContext(expression, { document, location: { href: "https://user:secret@example.test/release?token=private#tab" } }) } }
      },
      outerHtml: async () => { throw new Error("unexpected fallback") }, sanitizer: new PageSanitizer(),
    }
    const text = await readPageText(7, deps)
    const html = await readPageHtml(7, "#release", deps)
    assert.equal(text.data.text, "Release PROD-1")
    assert.equal(text.data.provenance.channel, channel)
    assert.equal(html.data.source, "runtime")
    assert.equal(html.data.html, "<section>Release PROD-1</section>")
    assert.equal(html.data.provenance.capture_status, "eligible")
    assert.deepEqual(html.data.provenance.scope, { kind: "selector", selector: "#release" })
    assert.ok(!JSON.stringify(html).includes("secret"))
    assert.ok(!JSON.stringify(html).includes("private"))
    assert.equal((html.data as any).observation_id, undefined)
  }
})

test("DOM fallback keeps selector and explicit clipping; malformed text is not a successful empty read", async () => {
  const deps = {
    tab: async () => ({ url: "https://example.test/release" }),
    evaluate: async () => { throw new Error("unavailable") },
    outerHtml: async (_id: number, selector: string) => { assert.equal(selector, "#one"); return { content: "x".repeat(500000), url: "https://example.test/release" } },
    sanitizer: new PageSanitizer(),
  }
  const html = await readPageHtml(7, "#one", deps)
  assert.equal(html.data.provenance.channel, "dom")
  assert.equal(html.data.provenance.coverage, "partial")
  assert.equal(html.data.truncated, true)
  let error = ""
  try { await readPageText(7, { ...deps, evaluate: async () => ({ result: {} }) }) }
  catch (value) { error = (value as Error).message }
  assert.equal(error, "PAGE_READ_INVALID_RESULT")
})

test("visible structure never accepts a new navigation, a subframe or unlisted tags", async () => {
  const original = (globalThis as any).chrome
  const origin = "https://example.test"
  const url = origin + "/page?secret#hidden"
  let first = url, last = url, reads = 0, injections = 0
  let result: any = { frameId: 0, result: { tags: ["main","section","h1"], truncated: false, url, title: "hidden" } }
  try {
    ;(globalThis as any).chrome = {
      tabs: { get: async (id: number) => {
        assert.equal(id, 7)
        return { url: ++reads % 2 === 1 ? first : last, title: "hidden" }
      } },
      scripting: { executeScript: async (args: any) => {
        injections++
        assert.deepEqual(args.target,{tabId:7, frameIds:[0]})
        assert.equal(args.world,"ISOLATED")
        assert.deepEqual(args.args,[{ mode:"structure", origin }])
        return [result]
      } },
    }
    assert.deepEqual(await visiblePageStructure(7, origin), { success:true, data:{
      tags:["main","section","h1"], truncated:false, channel:"isolated", frame:"top", origin, tab_id:7, path:"/page", navigation_key:(await browserSiteTarget(7,url))?.navigation_key,
    } })
    assert.equal(injections,1)
    for (const bad of ["https://other.test/", "https://alice:secret@example.test/", "file:///secret"]) {
      first = bad
      reads = 0
      assert.equal((await visiblePageStructure(7, origin)).success, false)
      assert.equal(injections,1)
    }
    first=url
    for (const bad of [
      { frameId: 1 }, { url: origin+"/page?changed" }, { tags:["main","input"] },
      { tags:["main","secret"] }, { tags:Array(65).fill("p") }, { last: origin+"/page?changed" },
    ]) {
      last=bad.last || url
      result={ frameId:bad.frameId ?? 0, result:{tags:bad.tags || ["h2"], truncated:false, url:bad.url || url} }
      reads=0
      assert.deepEqual(await visiblePageStructure(7, origin), {success:false,error:"PAGE_STRUCTURE_UNAVAILABLE"})
    }
  } finally { (globalThis as any).chrome=original }
})
