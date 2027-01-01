import { tokens } from "../ui/tokens"
import { comparisonRows } from "../utils/brief-comparison"
import type { Run } from "../utils/brief-delivery"

export function BriefComparison({ run }: { run: Run }) {
  const rows = comparisonRows(run)
  if (!rows.length) return null
  return <section data-testid="brief-comparison" style={{ marginBlock: 9, overflowWrap: "anywhere" }}>
    <strong>同一说法对照</strong>
    {rows.map(({ claim, message, kind, sources }, i) =>
      <div key={claim} data-testid={"brief-comparison-" + i} data-kind={kind}
        style={{ borderTop: "1px solid " + tokens.border, marginTop: 6, paddingTop: 6 }}>
        <div style={{ whiteSpace: "pre-wrap", unicodeBidi: "plaintext" }}>{claim}</div>
        <strong style={{ color: kind === "compared" ? tokens.textSecondary : tokens.warningText }}>{message}</strong>
        {sources.map(({ index, label, status, quote }) =>
          <div key={index} style={{ marginTop: 5 }}>
            <bdi>{label}</bdi> · {status}
            {quote && <blockquote style={{ borderInlineStart: "2px solid " + tokens.borderStrong, paddingInlineStart: 7,
              margin: "3px 0", color: tokens.textSecondary, whiteSpace: "pre-wrap", unicodeBidi: "plaintext" }}>{quote}</blockquote>}
          </div>)}
      </div>)}
  </section>
}
