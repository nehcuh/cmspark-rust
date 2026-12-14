import { tokens } from "../ui/tokens"

export const meetingReaderStyles = `
.meeting-workspace {container-type:inline-size}
.meeting-playback {padding:12px 16px;border-radius:16px;background:${tokens.bgElevated}}
.meeting-playback h2 {font-size:16px;margin:0 0 4px}.meeting-playback p {margin:4px 0;color:${tokens.textSecondary}}
.meeting-playback article>div {display:flex;align-items:center;gap:5px 10px;flex-wrap:wrap;padding:5px 0}
.meeting-playback article span {color:${tokens.textSecondary}}.meeting-playback button {margin-left:auto;min-height:34px;border:0;border-radius:14px;padding:4px 12px;background:${tokens.accentSoft};color:${tokens.accentText};font:inherit;cursor:pointer}
.meeting-playback audio,.meeting-playback video {width:100%;max-height:48vh}
.meeting-media-actions {display:flex;flex-wrap:wrap;gap:5px;margin-left:auto}.meeting-media-actions button {margin:0}
.meeting-workspace nav.meeting-views {display:flex;gap:1.4em;border-bottom:1px solid ${tokens.border};margin:8px 0}
.meeting-views button {background:transparent;border:0;border-bottom:2px solid transparent;padding:8px 1px;font-weight:600;line-height:1.5;font-family:inherit;font-size:14px;color:${tokens.textSecondary};cursor:pointer}
.meeting-views button[aria-pressed=true] {border-color:${tokens.accent};color:${tokens.text};font-weight:650}
.meeting-workspace .meeting-document {background:${tokens.bgElevated};border:1px solid ${tokens.border};border-radius:14px;overflow:hidden;overflow-wrap:anywhere}
.meeting-document header {padding:clamp(20px,5cqw,42px);background:${tokens.accentSoft};border-bottom:1px solid ${tokens.border}}
.meeting-document header h2 {margin:0;font:600 clamp(23px,4cqw,36px)/1.35 Georgia,"Songti SC",serif}
.meeting-document time,.meeting-turn small {font-variant-numeric:tabular-nums;color:${tokens.textSecondary}}
.meeting-document header time {display:block;margin-top:10px}
.meeting-outline,.meeting-document-body {padding:12px clamp(16px,4cqw,36px)}
.meeting-document-body {font-size:15px;line-height:1.8;overflow-x:auto}
.meeting-document-body :is(h1,h2,h3,h4) {margin:1.4em 0 .45em;color:${tokens.text};font-size:1.2em}
.meeting-document-body :is(h1,h2,h3,h4):first-child {margin-top:0}
.meeting-document-body li {margin:.45em 0}
.meeting-document-body :is(ul,ol) {padding-left:1.5em}
.meeting-document-body blockquote {border-inline-start:3px solid ${tokens.accent};margin-inline:0;padding-inline:1em}
.meeting-document-body :is(td,th) {border:1px solid ${tokens.border};padding:4px 8px}
.meeting-document-body table {border-collapse:collapse}
.meeting-document button {border:0;background:${tokens.accentSoft};border-radius:5px;color:${tokens.accentText};cursor:pointer;padding:3px 6px;margin:2px;font:inherit;font-size:12px}
.meeting-illustrated-point,.meeting-decisions-actions {display:grid;gap:.65rem;margin-block:.8rem;align-items:start}
.meeting-illustrated-point > *,.meeting-decisions-actions > * {min-width:0}
.meeting-illustrated-point p {margin:0}
.meeting-illustrated-point figure {margin:0 0 .65rem;padding:.45rem;background:${tokens.bgMuted};border:1px solid ${tokens.border};border-radius:8px}
.meeting-illustrated-point figure button {display:block;width:100%;margin:0;padding:0;overflow:hidden}
.meeting-illustrated-point img {display:block;width:100%;height:auto;max-height:17rem;object-fit:contain}
.meeting-illustrated-point figcaption {margin:.35rem .2rem 0;color:${tokens.textSecondary};font-size:12px;line-height:1.55}
.meeting-decisions-actions > section {padding:1rem;border:1px solid ${tokens.border};border-radius:8px}
.meeting-decisions-actions > section > :last-child {margin-bottom:0}
.meeting-list-columns {column-width:16rem;column-gap:1.25rem}
.meeting-list-columns > li {break-inside:avoid;page-break-inside:avoid}
@container (min-width: 42rem) {
  .meeting-illustrated-point {grid-template-columns:minmax(0,3fr) minmax(12rem,2fr);gap:1.5rem}
  .meeting-decisions-actions {grid-template-columns:repeat(2,minmax(0,1fr));gap:1rem}
}
.meeting-turn {padding:12px 0;border-bottom:1px solid ${tokens.border};scroll-margin-top:16px}
.meeting-turn:focus {outline:2px solid ${tokens.accent};outline-offset:2px}
.meeting-turn p {margin:5px 0 0;font-size:15px;line-height:1.75;white-space:pre-wrap;overflow-wrap:anywhere}
.meeting-chapter {display:flex;align-items:baseline;gap:1em;text-align:start;color:${tokens.text};width:100%;border:0;border-bottom:1px solid ${tokens.border};padding:14px 4px;background:transparent;font:inherit;cursor:pointer}
.meeting-chapter time {color:${tokens.accentText};font-variant-numeric:tabular-nums}
.meeting-setup {display:flex;flex-wrap:wrap;align-items:center;gap:10px;padding:12px 0}
.meeting-setup label {display:flex;align-items:center;gap:5px;font-size:12px}
.meeting-setup select {max-width:100%;padding:6px;border-radius:6px;color:${tokens.text};background:${tokens.bgElevated};border:1px solid ${tokens.border}}

.meeting-workspace.cm-workbench-meeting {max-width:1380px}
.meeting-workspace {min-width:0;box-sizing:border-box;line-height:1.5;font-family:${tokens.font}}
.meeting-workspace [hidden] {display:none !important}
.meeting-workspace :is(button,summary,input,textarea,select):focus-visible {outline:3px solid ${tokens.accent};outline-offset:2px}
.meeting-hero,.meeting-sheet-heading {display:flex;align-items:start;justify-content:space-between;gap:12px}
.meeting-hero {isolation:isolate;position:relative;overflow:hidden;min-height:124px;box-sizing:border-box;padding:clamp(16px,2.8cqw,32px);border-radius:28px 28px 8px 28px;background:${tokens.actionPrimary};color:${tokens.actionInk}}
.meeting-hero:after {content:"";pointer-events:none;position:absolute;z-index:-1;inset:0 0 0 auto;width:32%;background:radial-gradient(circle at 108% 114%,transparent 0 20%,currentColor 20.5% 23%,transparent 23.5% 32%,currentColor 32.5% 35%,transparent 35.5%),linear-gradient(114deg,transparent 20%,currentColor 20.5% 34%,transparent 34.5% 38%,currentColor 38.5% 48%,transparent 48.5%);opacity:.14}
.meeting-heading-text {min-width:0;overflow-wrap:anywhere}.meeting-heading-text h1 {font:750 clamp(30px,4.2cqw,54px)/1.16 ${tokens.font};letter-spacing:-.045em;margin:4px 0}
.meeting-context,.meeting-meta {font-size:13px}.meeting-meta {display:flex;flex-wrap:wrap;gap:4px 10px;margin-top:6px}.meeting-meta time,.meeting-recording-status time,.meeting-turn small,.meeting-document time,.meeting-document button[data-turn],.meeting-chapter time {font-family:Consolas,ui-monospace,monospace;font-variant-numeric:tabular-nums}
.meeting-collapse {min-height:35px;flex:none;color:inherit;border:1px solid currentColor;border-radius:22px;background:transparent;padding:5px 11px;font:inherit;cursor:pointer}
.meeting-capture-actions {display:flex;align-items:center;justify-content:space-between;gap:7px 12px;flex-wrap:wrap;padding:7px 12px;border-radius:12px 22px 22px 12px;background:${tokens.accentSoft}}
.meeting-capture-actions[data-recording=true] {position:sticky;top:0;z-index:3;background:${tokens.dangerSoft};border:1px solid ${tokens.borderStrong}}
.meeting-start-blocker {color:${tokens.textSecondary};font-size:13px}.meeting-action-buttons {display:flex;align-items:center;flex-wrap:wrap;gap:5px}
.meeting-action-buttons button {min-height:39px!important}.meeting-capture-actions [data-testid=meeting-stop-and-generate] {background:${tokens.dangerDeep}!important;color:white!important}
.meeting-recording-status {display:flex;align-items:center;gap:6px;color:${tokens.text}}.meeting-recording-status i {width:8px;height:8px;background:${tokens.danger};border-radius:50%}.meeting-recording-status time {font-size:16px}
.meeting-workspace nav.meeting-views {gap:clamp(9px,2.4cqw,28px);flex-wrap:wrap;margin:1px 0 7px}.meeting-views button {min-height:40px;position:relative;border:0!important}.meeting-views button[aria-pressed=true] {color:${tokens.accentText}}.meeting-views button[aria-pressed=true]:after {content:"";position:absolute;inset:auto 1px 0;height:4px;border-radius:8px 8px 0 0;background:${tokens.actionPrimary}}
.meeting-configuration {display:grid;gap:10px;padding:15px;background:${tokens.bgElevated};border-radius:18px}.meeting-transcript-pane {padding:14px;background:${tokens.bgElevated};border-radius:18px}.meeting-transcript-pane h2 {font-size:19px;margin:0 0 8px}.meeting-title-field {font-size:13px;font-weight:600}.meeting-configuration[data-capturing=true] .meeting-title-field {display:none}.meeting-title-field input {font:inherit;min-height:37px}
.meeting-setup {align-items:end;padding:0}.meeting-setup label {min-height:36px;flex-wrap:wrap}.meeting-setup input[type=checkbox],.meeting-editor input[type=checkbox] {accent-color:${tokens.actionPrimary};width:16px;height:16px}
.meeting-report {min-width:0;display:grid;gap:9px}.meeting-report-actions {display:flex;justify-content:flex-end;align-items:center;gap:6px 12px;flex-wrap:wrap}.meeting-report-actions strong {margin-right:auto}.meeting-report-actions button {min-height:32px}
.meeting-reading {min-width:0;display:grid;gap:12px;align-items:start}.meeting-reading>* {min-width:0}
.meeting-workspace .meeting-document {border:0;border-radius:22px;background:${tokens.bgElevated}}
.meeting-document header h2 {font-family:${tokens.font};font-weight:700}.meeting-outline {padding-top:13px;padding-bottom:4px;color:${tokens.textSecondary}}.meeting-outline summary {min-height:32px;display:list-item;width:fit-content;cursor:pointer}
.meeting-document-body {padding:clamp(12px,2.3cqw,28px);container-type:inline-size}.meeting-document-body :is(h1,h2,h3,h4) {font-size:clamp(18px,2.5cqw,26px);letter-spacing:-.035em}
.meeting-document button[data-turn],.meeting-document button[data-frame] {color:${tokens.accentText};min-height:30px;border-radius:9px}
.meeting-illustrated-point figure {background:${tokens.bgMuted};border:0;border-radius:14px;padding:.45rem}.meeting-decisions-actions > section {background:${tokens.bgMuted};border:0;border-radius:14px}
@container (min-width:50rem) {
  .meeting-reading:has(.meeting-editor) {grid-template-columns:minmax(0,1fr) minmax(245px,30%);column-gap:16px}
  .meeting-reading>.meeting-document {grid-row:1;grid-column:1}
  .meeting-reading>.meeting-editor {grid-row:1;grid-column:2;position:sticky;top:8px}
  .meeting-reading:has(.meeting-draft,.meeting-proposal) {grid-template-columns:minmax(0,1fr) minmax(300px,42%)}
}
@container (max-width:29rem) {
  .meeting-hero {min-height:100px;padding:13px 15px}.meeting-heading-text h1 {font-size:29px}.meeting-collapse {min-height:32px;padding:4px 8px}
  .meeting-capture-actions {padding:7px 8px}.meeting-action-buttons button {min-height:35px!important;padding:5px 8px!important}
  .meeting-workspace nav.meeting-views {gap:10px}.meeting-configuration {padding:12px}.meeting-setup select {max-width:100%}
}
`
