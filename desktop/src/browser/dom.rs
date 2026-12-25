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
  const mutatingField = /comment|message|post|reply|e-?mail|phone|mobile|address|street|zip|postal|order|buy|purchase|pay(ment)?|amount|price|billing|invoice|checkout|transfer|delete|remove|publish|apply|register|sign.?up|subscribe|feedback|review|bio|profile|memo|note|subject|body|content|评论|留言|发布|发帖|私信|邮箱|手机|电话|地址|下单|购买|支付|付款|金额|账单|发票|结账|结算|充值|提现|汇款|转账|删除|注册|订阅|反馈|备注|正文/i;
  const searchSignal = /search|query|find|filter|lookup|keyword|搜索|查找|检索|筛选|过滤|关键词|(?:^|[\s_-])(?:q|s)(?:$|[\s_-])/i;
  const searchSubmitSignal = /search|query|find|filter|lookup|搜索|查找|检索|筛选|过滤|查询/i;
  const mutatingAction = /submit|send|post|publish|comment|reply|order|buy|purchase|pay(ment)?|checkout|confirm|delete|remove|transfer|save|create|register|sign.?up|log.?in|sign.?in|log.?out|sign.?out|subscribe|提交|发送|发布|评论|下单|购买|支付|付款|结账|结算|充值|提现|汇款|确认|删除|转账|保存|注册|登录|注销|退出/i;
  const safeNavSignal = /search|find|filter|sort|next|prev|previous|page|more|expand|collapse|show|hide|tab|close|menu|go|clear|reset|搜索|查找|检索|筛选|排序|下一页|上一页|展开|收起|更多|切换|关闭|菜单|查看/i;
  // Unified negative semantic classifier (`R8-P0-01`): ANY sensitive, transactional
  // field, or mutating action semantics override positive search/nav predicates
  // consistently across forms, associated controls, submitters, links, and nav buttons.
  const hasNegativeSemantics = text => sensitive.test(text) || mutatingAction.test(text) || mutatingField.test(text);
  const metadata = e => ["id","name","type","role","autocomplete","placeholder","aria-label","title","data-action"].map(k=>attr(e,k));
  const semanticMetadata = e => ["id","name","role","autocomplete","placeholder","aria-label","title","data-action"].map(k=>attr(e,k));
  const labelledByText = e => (attr(e,"aria-labelledby") || "")
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 8)
    .map(id => {
      const ref = doc.getElementById(id);
      return ref ? textOf(ref) : "";
    })
    .filter(Boolean);
  const allSemanticSources = (e, editable) => {
    const labelTexts = e.labels ? Array.from(e.labels).map(l => textOf(l)) : [];
    const visibleCaption = editable ? "" : textOf(e);
    return [
      attr(e,"aria-label"),
      ...labelledByText(e),
      ...labelTexts,
      visibleCaption,
      !editable ? attr(e,"value") : "",
      attr(e,"alt"),
      attr(e,"placeholder"),
      attr(e,"title"),
      attr(e,"aria-description"),
      ...semanticMetadata(e),
    ].filter(Boolean);
  };
  const isEditableControl = f =>
    f instanceof HTMLTextAreaElement ||
    (f instanceof HTMLInputElement && ["text","search"].includes((f.type || "text").toLowerCase()));
  const restricted = attrs => attrs.some(v => v.length > 256 || sensitive.test(v));
  const safeURL = raw => {
    if (typeof raw !== "string") return false;
    try {
      const u = new URL(raw, doc.baseURI);
      return ["http:","https:"].includes(u.protocol) && u.origin === scope && !u.username && !u.password;
    } catch { return false; }
  };
  const formElementsGet = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "elements").get;
  const formActionGet = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "action").get;
  const formTargetGet = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "target").get;
  const formMethodGet = Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, "method").get;
  const effectiveSubmit = (form, submitter) => {
    const method = ((submitter && submitter.hasAttribute("formmethod")
      ? submitter.formMethod : formMethodGet.call(form)) || "get").toLowerCase();
    const action = submitter && submitter.hasAttribute("formaction")
      ? submitter.formAction : formActionGet.call(form);
    const target = (submitter && submitter.hasAttribute("formtarget")
      ? submitter.formTarget : formTargetGet.call(form)) || "";
    return { method, action, target };
  };
  const formAssociatedControls = form => {
    const out = [];
    const seen = new Set();
    // Query in DOM document order so `<input type="image">` (omitted by `form.elements`)
    // AND externally associated controls (`form="..."`) preserve exact HTML Living
    // Standard tree order for `findDefaultSubmitter()` (`R9-P0-01`).
    for (const el of Array.from(doc.querySelectorAll("button,input,textarea,select,fieldset,object,output"))) {
      if (el.form === form && !seen.has(el)) {
        seen.add(el);
        out.push(el);
      }
    }
    const fields = formElementsGet.call(form);
    if (fields instanceof HTMLFormControlsCollection) {
      for (const f of Array.from(fields)) {
        if (!seen.has(f)) {
          seen.add(f);
          out.push(f);
        }
      }
    }
    return out;
  };
  const findDefaultSubmitter = form =>
    formAssociatedControls(form).find(f =>
      (f instanceof HTMLButtonElement && f.type === "submit") ||
      (f instanceof HTMLInputElement && (f.type === "submit" || f.type === "image"))
    ) || null;
  const submitterIsPublicSearch = submitter => {
    if (!submitter) return true;
    if (submitter.matches(":disabled") || submitter.closest("[aria-disabled=true]")) return false;
    const subAttrs = metadata(submitter);
    if (restricted(subAttrs)) return false;
    // Collect ALL semantic sources independently of display-label precedence (`R6-P0-01`):
    // accessible label, visible caption, alt, value, title, aria-labelledby, aria-description,
    // and semantic attributes.
    const semParts = allSemanticSources(submitter, false);
    const semJoined = semParts.join(" ").trim();
    if (!semJoined || hasNegativeSemantics(semJoined)) return false;
    return searchSubmitSignal.test(semJoined);
  };
  const isGetSearchForm = form => {
    if (!(form instanceof HTMLFormElement)) return false;
    const fields = formElementsGet.call(form);
    if (!(fields instanceof HTMLFormControlsCollection)) return false;
    const arr = formAssociatedControls(form);
    if (arr.length > 16) return false;
    if (doc.querySelector("base[target]")) return false;
    const formSem = [
      attr(form,"aria-label"),
      attr(form,"aria-description"),
      ...labelledByText(form),
      attr(form,"title"),
      attr(form,"id"),
      attr(form,"name"),
      attr(form,"data-action"),
    ].filter(Boolean).join(" ");
    if (restricted(metadata(form)) || hasNegativeSemantics(formSem)) {
      return false;
    }
    // Apply sensitive and transactional semantic exclusions across EVERY form-associated
    // control — including hidden fields (`R9-P0-01`), `<input type="image">`, and
    // associated `<label>`s — BEFORE positive search signals (`R7-P0-01`, `R8-P0-01`).
    for (const f of arr) {
      if (f.matches("input[type=password],input[type=file],input[type=email],input[type=tel],textarea") || restricted(metadata(f))) {
        return false;
      }
      const fEditable = isEditableControl(f);
      const fSem = allSemanticSources(f, fEditable).join(" ");
      if (hasNegativeSemantics(fSem)) return false;
    }
    const textInputs = arr.filter(f => f instanceof HTMLInputElement && ["text","search"].includes((f.type || "text").toLowerCase()));
    if (textInputs.length === 0 || textInputs.length > 2) return false;
    return textInputs.some(f => {
      const joined = allSemanticSources(f, true).join(" ");
      return f.type === "search" || attr(f,"role") === "searchbox" || !!f.closest("[role=search]") || searchSignal.test(joined);
    });
  };
  const isSafeGetSearchSubmission = (form, submitter) => {
    if (!isGetSearchForm(form)) return false;
    const eff = effectiveSubmit(form, submitter);
    if (eff.method !== "get" || !safeURL(eff.action) || !["", "_self"].includes(eff.target)) return false;
    return submitterIsPublicSearch(submitter);
  };
  const classifyScope = (e, editable, link, button, label, attrs) => {
    const allSem = [label, ...allSemanticSources(e, editable)].join(" ");
    const joined = [allSem, ...attrs].join(" ");
    if (sensitive.test(allSem)) return "restricted";
    if (editable) {
      if (!(e instanceof HTMLInputElement) || !["text","search"].includes(e.type)) return "restricted";
      if (hasNegativeSemantics(joined)) return "restricted";
      const positiveSearch = e.type === "search" || attr(e,"role") === "searchbox" ||
        !!e.closest("[role=search],form[role=search]") || searchSignal.test(joined);
      if (!positiveSearch) return "restricted";
      if (e.form) {
        const defSub = findDefaultSubmitter(e.form);
        if (!isSafeGetSearchSubmission(e.form, defSub)) return "restricted";
      }
      return "public_search_input";
    }
    if (link) {
      if (hasNegativeSemantics(allSem)) return "restricted";
      return "public_nav_click";
    }
    if (button) {
      if (e.form && e.type === "submit") {
        return isSafeGetSearchSubmission(e.form, e) ? "public_search_submit" : "restricted";
      }
      if (hasNegativeSemantics(allSem)) return "restricted";
      if (safeNavSignal.test(allSem) || !!e.closest("[role=search],nav,[role=navigation],[role=tablist]")) {
        return "public_nav_click";
      }
      return "restricted";
    }
    return "restricted";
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
      const fields = formElementsGet.call(e.form);
      const assoc = formAssociatedControls(e.form);
      if (!(fields instanceof HTMLFormControlsCollection) || assoc.length > 256 ||
          !safeURL(e.hasAttribute("formaction") ? e.formAction : formActionGet.call(e.form)) ||
          !["", "_self"].includes(e.formTarget || formTargetGet.call(e.form)) || doc.querySelector("base[target]") ||
          assoc.some(f => f.matches("input[type=password],input[type=file]") || restricted(metadata(f)) || sensitive.test(allSemanticSources(f, isEditableControl(f)).join(" ")))) return;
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
    const semAll = allSemanticSources(e, editable).join(" ");
    if (restricted(attrs) || sensitive.test(label) || sensitive.test(caption) || sensitive.test(semAll)) return;
    const action_scope = classifyScope(e, editable, link, button, label, attrs);
    const submitSig = button && e.form && e.type === "submit"
      ? effectiveSubmit(e.form, e)
      : (editable && e.form ? effectiveSubmit(e.form, findDefaultSubmitter(e.form)) : null);
    return {node:e, label, editable, action_scope, signature:JSON.stringify([label,attrs,e.localName,action_scope,link ? e.href : "",
      submitSig ? [submitSig.action,submitSig.method,submitSig.target] : null,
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
    const visibleBox = el => !!el && el.isConnected && el.ownerDocument === doc &&
      !el.closest("[hidden],[inert],[aria-hidden=true]") &&
      el.checkVisibility({checkOpacity:true,checkVisibilityCSS:true});
    const loginWall = Array.from(doc.querySelectorAll("input[type=password],input[autocomplete*=one-time-code],input[name*=otp i],input[id*=otp i]"))
      .some(el => visibleBox(el));
    return {url:location.origin+location.pathname,full_url:url,title:clean(doc.title,256),
      text:Array.from(text).slice(0,16384).join(""),truncated,login_wall:loginWall,
      elements:first.rows.map(({label,editable,action_scope})=>({label,editable,action_scope}))};
  };
  return function(index,value,mode) {
    if (!allowed()) return doc.hidden ? "hidden" : false;
    if (arguments.length === 0) return read();
    const expected = first.rows[index];
    if (mode === "enter") {
      if (!expected || !expected.editable) return false;
    } else if (!expected || expected.editable !== (typeof value === "string")) {
      return false;
    }
    const current = gather();
    if (current.total === null || current.total !== first.total || current.rows.length !== first.rows.length ||
        current.rows.some((r,i)=>r.node !== first.rows[i].node || r.signature !== first.rows[i].signature)) return false;
    const e = expected.node;
    if (mode === "enter") {
      // Safe public search/input Enter submission following HTML Living Standard
      // implicit-submission rules (`P1 #4`, `P1 #5`):
      // - `<textarea>` NEVER triggers implicit form submission.
      // - Scan `button,input,textarea,select` where `el.form === form` in tree
      //   order to resolve the true default button (including `<input type="image">`).
      // - When no default button exists, allow submission ONLY if <= 1 implicit-
      //   submission-blocking input exists.
      // - Bind original form/submitter/method/action/target + retained focus
      //   across synchronous focus/keyboard handlers, returning `"post_dispatch_aborted"`
      //   if post-event checks fail AFTER page event handlers have already run.
      // - Activate default buttons via native `.click()` (honoring button click
      //   cancellation handlers and submitter overrides per HTML §4.10.21.2).
      if (!(e instanceof HTMLInputElement) || !["text", "search"].includes(e.type)) return false;
      const blockingTypes = new Set([
        "text", "search", "url", "tel", "email", "password",
        "date", "month", "week", "time", "datetime-local", "number"
      ]);
      const inspectImplicitForm = () => {
        if (!allowed() || !e.isConnected || e.ownerDocument !== doc) return { ok: false };
        const form = e.form;
        if (!form) return { ok: true, form: null, submitter: null, method: "", action: "", target: "" };
        if (!(form instanceof HTMLFormElement)) return { ok: false };
        const fields = formElementsGet.call(form);
        if (!(fields instanceof HTMLFormControlsCollection) || fields.length > 256 ||
            doc.querySelector("base[target]")) return { ok: false };
        const allFormControls = Array.from(doc.querySelectorAll("button,input,textarea,select"))
          .filter(el => el.form === form);
        if (allFormControls.length > 256) return { ok: false };
        if (allFormControls.some(f => f.matches("input[type=password],input[type=file]") || restricted(metadata(f)) || sensitive.test(allSemanticSources(f, isEditableControl(f)).join(" ")))) {
          return { ok: false };
        }
        const defaultSubmit = findDefaultSubmitter(form);
        if (defaultSubmit) {
          if (defaultSubmit.matches(":disabled") || defaultSubmit.closest("[aria-disabled=true]")) {
            return { ok: false };
          }
        } else {
          const blockingCount = allFormControls.filter(f =>
            f instanceof HTMLInputElement && blockingTypes.has((f.type || "text").toLowerCase())
          ).length;
          if (blockingCount > 1) return { ok: false };
        }
        const eff = effectiveSubmit(form, defaultSubmit);
        if (!safeURL(eff.action) || !["", "_self"].includes(eff.target) || eff.method !== "get") {
          return { ok: false };
        }
        // For positively classified `public_search_input` targets (enforced by Phase 2B),
        // apply the exact same unified `isSafeGetSearchSubmission` authorization check live
        // across both pre-keydown and post-keydown checks (`R4-P0-01`).
        if (expected.action_scope === "public_search_input" && !isSafeGetSearchSubmission(form, defaultSubmit)) {
          return { ok: false };
        }
        return { ok: true, form, submitter: defaultSubmit, method: eff.method, action: eff.action, target: eff.target };
      };
      const before = inspectImplicitForm();
      if (!before.ok) return false;
      e.focus();
      const kd = new KeyboardEvent("keydown",{key:"Enter",code:"Enter",keyCode:13,which:13,bubbles:true,cancelable:true});
      let submitAllowed = e.dispatchEvent(kd);
      if (submitAllowed) {
        const kp = new KeyboardEvent("keypress",{key:"Enter",code:"Enter",keyCode:13,which:13,bubbles:true,cancelable:true});
        submitAllowed = e.dispatchEvent(kp);
      }
      e.dispatchEvent(new KeyboardEvent("keyup",{key:"Enter",code:"Enter",keyCode:13,which:13,bubbles:true,cancelable:true}));
      if (submitAllowed) {
        const after = inspectImplicitForm();
        if (!after.ok || doc.activeElement !== e ||
            after.form !== before.form || after.submitter !== before.submitter ||
            after.method !== before.method || after.action !== before.action ||
            after.target !== before.target) {
          return "post_dispatch_aborted";
        }
        if (after.form) {
          if (after.submitter) {
            HTMLElement.prototype.click.call(after.submitter);
          } else if (typeof HTMLFormElement.prototype.requestSubmit === "function") {
            HTMLFormElement.prototype.requestSubmit.call(after.form);
          } else {
            return "post_dispatch_aborted";
          }
        }
      }
      return true;
    }
    if (!expected.editable) {
      if (((e instanceof HTMLButtonElement && e.type === "submit") ||
           (e instanceof HTMLInputElement && (e.type === "submit" || e.type === "image"))) &&
          e.form && expected.action_scope === "public_search_submit") {
        if (!isSafeGetSearchSubmission(e.form, e)) return false;
      }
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

pub(super) const SCROLL: &str = r#"
function(scope, dx, dy) {
  "use strict";
  const parsed = new URL(location.href);
  if (self !== top || location.origin !== scope || parsed.username || parsed.password || document.hidden) {
    return document.hidden ? "hidden" : false;
  }
  const cx = Math.max(-4000, Math.min(4000, Number(dx) || 0));
  const cy = Math.max(-4000, Math.min(4000, Number(dy) || 0));
  const beforeX = window.scrollX, beforeY = window.scrollY;
  window.scrollBy({ left: cx, top: cy, behavior: "instant" });
  return {
    moved: window.scrollX !== beforeX || window.scrollY !== beforeY,
    scrollX: Math.round(window.scrollX),
    scrollY: Math.round(window.scrollY)
  };
}
"#;
