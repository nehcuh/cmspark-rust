// Plasmo tab page → tabs/embedded-terminal.html（#432 内嵌终端）
// Spec: docs/superpowers/specs/2026-09-06-embedded-terminal-design.md

import { TerminalApp } from "../terminal/TerminalApp"

import { ReviewPanel } from "../terminal/ReviewPanel"

export default function EmbeddedTerminalPage() {
  const query = new URLSearchParams(window.location.search)
  if (query.has("readonly") && query.has("review_id")) {
    return <ReviewPanel thread={query.get("thread_id") || ""} review={query.get("review_id") || ""} />
  }
  return <TerminalApp />
}
