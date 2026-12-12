//! Only the DOM can atomically check a live element's identity and act in one
//! rendering turn. Keep the isolated-world adapter fixed, like
//! chrome-extension/src/background/interactive-snapshot.ts. All inputs travel
//! as CDP data arguments. The closure and nodes stay in this document and are
//! retired by Runtime.releaseObjectGroup before the next snapshot.
pub(super) const CAPTURE: &str = r#"
function(scope) {
  "use strict";
  const doc = document, url = location.href, parsed = new URL(url);
  const allowed = () => self === top && document === doc && location.href === url &&
    location.origin === scope && !parsed.username && !parsed.password && !doc.hidden &&
    ["text/html", "application/xhtml+xml"].includes(doc.contentType);
  if (!allowed()) return doc.hidden ? "hidden" : false;
  if (doc.readyState === "loading" || !doc.body) return "loading";

  const attr = (e,k) => Element.prototype.getAttribute.call(e,k) || "";
  const clean = (s,n) => Array.from(s.slice(0,n*2).replace(/[\ud800-\udfff]/gu,"\uFFFD").replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g," ")
    .replace(/\s+/g," ").trim()).slice(0,n).join("");
  const ignored = "script,style,noscript,template,iframe,object,embed,input,textarea,select,option,[contenteditable],[role=textbox],[role=combobox],[role=searchbox],[aria-hidden=true],[hidden],[inert]";
  const shown = e => {
    if (!e || !e.isConnected || e.ownerDocument !== doc || e.closest("[hidden],[inert],[aria-hidden=true]")) return false;
    return e.checkVisibility({checkOpacity:true,checkVisibilityCSS:true}) && getComputedStyle(e).webkitTextSecurity === "none";
  };
  const textOf = e => {
    if (!shown(e)) return "";
    const walk = doc.createTreeWalker(e, NodeFilter.SHOW_TEXT);
    let text = "", visits = 0;
    for (let n=walk.nextNode(); n; n=walk.nextNode()) {
      if (++visits > 32 || text.length >= 256) break;
      const p=n.parentElement;
      if (p && !p.closest(ignored) && !p.isContentEditable && shown(p)) text += " " + n.data.slice(0,256);
    }
    return text.trim();
  };
  const sensitive = /pass(word|code)?|one[-_ ]?time|otp|token|secret|credential|login|user.?name|card.?number|cc-|cvv|cvc|(?:^|[^a-z])pin(?:$|[^a-z])|pin.?code|security.?code|private.?key|api.?key|密码|口令|登录|验证码|安全码|通行码|密钥|银行卡|信用卡|身份证/i;
  const metadata = e => ["id","name","type","role","autocomplete","placeholder","aria-label","title","data-action"].map(k=>attr(e,k));
  const restricted = attrs => attrs.some(v => v.length > 256 || sensitive.test(v));
  const safeURL = raw => {
    if (typeof raw !== "string") return false;
    try {
      const u = new URL(raw, doc.baseURI);
      return ["http:","https:"].includes(u.protocol) && u.origin === scope && !u.username && !u.password;
    } catch { return false; }
  };
  const describe = e => {
    const editable = e instanceof HTMLTextAreaElement ||
      (e instanceof HTMLInputElement && ["text","search"].includes(e.type));
    const link = e instanceof HTMLAnchorElement && attr(e,"href") && safeURL(e.href) &&
      !e.hasAttribute("download") && (!e.target || e.target === "_self") && !doc.querySelector("base[target]");
    const button = e instanceof HTMLButtonElement && e.type !== "reset";
    if ((!editable && !link && !button) || !shown(e) || e.isContentEditable || e.matches(":disabled,[readonly],[aria-readonly=true]") ||
        e.closest("[aria-disabled=true]")) return;
    if (button && e.form && e.type === "submit") {
      // Linked controls may live outside the form. Reject named properties
      // that shadow form members and forms containing credential/file fields.
      const fields = e.form.elements;
      if (!(fields instanceof HTMLFormControlsCollection) || fields.length > 256 ||
          !safeURL(e.hasAttribute("formaction") ? e.formAction : e.form.action) ||
          !["", "_self"].includes(e.formTarget || e.form.target) || doc.querySelector("base[target]") ||
          Array.from(fields).some(f => f.matches("input[type=password],input[type=file]") || restricted(metadata(f)))) return;
    }
    const r = e.getBoundingClientRect(), left = Math.max(0,r.left), top = Math.max(0,r.top);
    const right = Math.min(innerWidth,r.right), bottom = Math.min(innerHeight,r.bottom);
    if (!(right > left && bottom > top)) return;
    const hit = doc.elementFromPoint((left+right)/2,(top+bottom)/2);
    if (!hit || !(hit === e || e.contains(hit))) return;
    const named = editable && e.labels && e.labels.length ? textOf(e.labels[0]) : "";
    const caption = editable ? named : textOf(e);
    const label = clean(attr(e,"aria-label") || attr(e,"placeholder") || caption || attr(e,"title") || "",64);
    if (!label || e.parentElement?.closest("button,a[href]")) return;
    const attrs = metadata(e);
    if (restricted(attrs) || sensitive.test(label) || sensitive.test(caption)) return;
    return {node:e, label, editable, signature:JSON.stringify([label,attrs,e.localName,link ? e.href : "",
      button && e.form ? [e.form.action,e.form.method,e.form.target,e.formAction,e.formTarget] : null,
      editable ? e.value.length === 0 : null, r.x,r.y,r.width,r.height])};
  };
  const gather = () => {
    const raw = [], counts = new Map();
    // Decorative nodes should not exhaust the control budget. Never offer
    // a label if the scan cannot establish uniqueness across all candidates.
    const controls = doc.body.querySelectorAll("button,a[href],input,textarea");
    if (controls.length > 5000) return {rows:[], overflow:true, total:null};
    let total = 0;
    for (const e of controls) {
      const item = describe(e);
      if (!item) continue;
      total++;
      if (raw.length < 64) raw.push(item);
      // A duplicate beyond the display cap invalidates the earlier row too.
      if (total <= 64 || counts.has(item.label))
        counts.set(item.label,(counts.get(item.label)||0)+1);
    }
    return {rows:raw.filter(r=>counts.get(r.label)===1),overflow:total>64,total};
  };
  const first = gather();
  const read = () => {
    let text = "", visits = 0, truncated = first.overflow;
    const walk = doc.createTreeWalker(doc.body,NodeFilter.SHOW_TEXT);
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      if (++visits > 7500) { truncated = true; break }
      const e = n.parentElement;
      if (!e || e.closest(ignored) || !shown(e) || e.isContentEditable || e.getClientRects().length === 0) continue;
      const line = clean(n.data,16384);
      if (line) text += (text ? "\n" : "") + line;
      if (text.length > 16384 || n.data.length > 16384) { truncated = true; break }
    }
    return {url:location.origin+location.pathname,title:clean(doc.title,256),
      text:Array.from(text).slice(0,16384).join(""),truncated,
      elements:first.rows.map(({label,editable})=>({label,editable}))};
  };
  return function(index,value) {
    if (!allowed()) return doc.hidden ? "hidden" : false;
    if (arguments.length === 0) return read();
    const expected = first.rows[index];
    if (!expected || expected.editable !== (typeof value === "string")) return false;
    const current = gather();
    if (current.total === null || current.total !== first.total || current.rows.length !== first.rows.length ||
        current.rows.some((r,i)=>r.node !== first.rows[i].node || r.signature !== first.rows[i].signature)) return false;
    const e = expected.node;
    if (!expected.editable) {
      HTMLElement.prototype.click.call(e);
    } else {
      const proto = e instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto,"value").set.call(e,value);
      e.dispatchEvent(new Event("input",{bubbles:true}));
      if (e.isConnected && allowed()) e.dispatchEvent(new Event("change",{bubbles:true}));
    }
    return true;
  };
}
"#;
