import test from "node:test"
import assert from "node:assert/strict"
import { buildCodingTaskPackage } from "../src/sidepanel/coding-handoff/task-package"

const task = {
  goal: "核对折扣计算",
  pageUrl: "https://example.invalid/hidden-tab",
  pageTitle: "hidden-title",
  dialogSummary: "hidden-chat",
  pageExcerpt: "hidden-page",
}

test("review and proposal packages only include explicitly selected context", () => {
  for (const mode of ["review_readonly", "propose_diff"] as const) {
    const pkg = buildCodingTaskPackage({ ...task, mode }).markdown
    assert.match(pkg, /核对折扣计算/)
    assert.match(pkg, /不要修改文件/)
    assert.match(pkg, mode === "review_readonly" ? /仅审查/ : /仅起草修改/)
    assert.doesNotMatch(pkg, /hidden-|写码请|commit\/push/)
    const dialog = buildCodingTaskPackage({ ...task, mode, includeDialog: true }).markdown
    assert.match(dialog, /hidden-chat/)
    assert.doesNotMatch(dialog, /hidden-(?:title|tab|page)/)
    const page = buildCodingTaskPackage({ ...task, mode, includeUrl: true }).markdown
    assert.match(page, /hidden-tab/)
    assert.match(page, /hidden-title/)
    assert.doesNotMatch(page, /hidden-(?:chat|page)/)
  }
})
