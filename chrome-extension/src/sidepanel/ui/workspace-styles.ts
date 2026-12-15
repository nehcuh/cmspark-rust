import { tokens, workspaceThemeCSS } from "./tokens"

/** Scoped shell styles; colors remain owned by tokens.ts. */
export const workspaceCSS = `
${workspaceThemeCSS}
.cm-projects{font-size:12px;padding:8px 0;border-bottom:1px solid ${tokens.border}}
.cm-projects summary{cursor:pointer;min-height:32px}.cm-project-controls{display:flex;flex-direction:column;gap:8px;padding:8px 2px}.cm-project-controls p{margin:0;overflow-wrap:anywhere}.cm-project-controls form,.cm-project-controls label{display:flex;flex-direction:column;gap:6px}.cm-project-controls input,.cm-project-controls select,.cm-project-controls button{box-sizing:border-box;max-width:100%;min-height:32px;font:inherit}.cm-project-controls button{white-space:normal}.cm-project-controls [role=alert]{color:${tokens.danger}}
.cm-workspace{display:flex;height:100dvh;min-height:0;width:100%;overflow:hidden;position:relative;background:${tokens.bg};font-family:${tokens.font};color:${tokens.text}}
.cm-workspace-main{display:flex;flex-direction:column;flex:1;min-width:0;min-height:0;position:relative}
.cm-navigation{width:220px;height:100%;box-sizing:border-box;flex-shrink:0;display:flex;flex-direction:column;padding:20px 12px 12px;background:${tokens.bgMuted};border-right:1px solid ${tokens.border};gap:6px;overflow-y:auto}
.cm-workspace-layered{display:flex;flex-direction:column;height:100dvh}
.cm-workspace-layered .cm-navigation{width:100%;height:auto;border-right:0;border-bottom:1px solid ${tokens.border}}
.cm-shell-column{display:flex;flex-direction:column;flex:1;min-width:0;min-height:0}
.cm-shell-layers{flex:1;min-height:0;overflow:auto}
.cm-shell-bottom{position:relative;z-index:2;flex-shrink:0}
.cm-tool-groups{display:flex;flex-direction:column;gap:8px;padding:8px 2px}
.cm-tool-groups p{margin:0;color:${tokens.textMuted};font-size:11px}
[aria-label="工作区导航"] .cm-navigation{width:100%}
.cm-nav-brand{display:flex;align-items:center;gap:10px;padding:0 8px 16px;font-size:17px;letter-spacing:-.045em}
.cm-nav-brand .cm-icon-button{margin-left:auto}
.cm-workspace .cm-nav-brand{font-size:20px;--cm-brand-ink:${tokens.actionPrimary}}
.cm-workspace .cm-nav-brand strong{color:${tokens.text}}
.cm-workspace .cm-workspace-destinations .cm-nav-item{border-radius:12px;min-height:40px;padding-inline:12px;gap:12px;font-size:14px;color:${tokens.textSecondary}}
.cm-workspace .cm-workspace-destinations .cm-nav-item[aria-current=page]{color:${tokens.accentText}}
.cm-workspace-full .cm-nav-new{padding-inline:12px;border-radius:10px;font-weight:500;min-height:38px}
.cm-workspace-full .cm-nav-new:hover{border-color:${tokens.borderStrong}}
.cm-workspace-full .cm-nav-brand{font-size:18px;letter-spacing:-.035em;padding-bottom:12px}
.cm-workspace-full .cm-nav-search-label{padding-inline:4px}
.cm-workspace-full .cm-nav-manage:hover{color:${tokens.accent}}
.cm-workspace-full .cm-navigation:not([data-destination=chat]) .cm-nav-thread[aria-current=page]:not(:hover){background:transparent;color:${tokens.textSecondary};font-weight:400}
@media(min-width:1200px){.cm-workspace-full .cm-navigation{width:244px;padding-inline:16px}}
.cm-nav-new,.cm-nav-item,.cm-nav-thread{font:inherit;border:0;border-radius:${tokens.radiusMd}px;cursor:pointer;display:flex;align-items:center;gap:10px;text-align:left;min-height:36px;width:100%;padding:8px 10px;color:${tokens.text};background:transparent;font-size:13px;flex-shrink:0}
.cm-nav-new{background:${tokens.bgElevated};border:1px solid ${tokens.border};margin-bottom:10px;font-weight:500}
.cm-nav-item:hover,.cm-nav-thread:hover,.cm-icon-button:hover{background:${tokens.bgHover}}
.cm-nav-tools{flex:none;border-top:1px solid ${tokens.border};margin-top:4px}.cm-nav-tools summary{box-sizing:border-box;cursor:pointer;min-height:36px;padding:10px 4px;font-size:12px;color:${tokens.textSecondary}}.cm-nav-tools summary:focus-visible{outline:2px solid currentColor;outline-offset:2px}
.cm-nav-resources{display:grid;grid-template-columns:1fr 1fr;gap:2px;margin-bottom:16px}
.cm-nav-resources .cm-nav-item{font-size:12px;gap:6px;padding:8px 6px;min-width:0}
.cm-nav-resources .cm-nav-browser{grid-column:1/-1}
.cm-nav-resources .cm-nav-item span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.cm-nav-section{display:flex;align-items:center;justify-content:space-between;font-size:12px;color:${tokens.textSecondary};padding:0 8px}
.cm-nav-conversations{display:flex;flex-direction:column;flex:1;min-height:132px;gap:6px;overflow:hidden}.cm-nav-conversations[data-collapsed="true"]{flex:none;min-height:36px}
.cm-nav-collapse{display:flex;align-items:center;gap:4px;padding:0;border:0;min-height:36px;background:transparent;color:inherit;font:inherit;cursor:pointer}.cm-nav-collapse[aria-expanded="false"] svg{transform:rotate(-90deg)}
.cm-nav-conversation-body{display:flex;flex-direction:column;flex:1;min-height:0;overflow-y:auto}.cm-nav-conversation-body[hidden]{display:none}
.cm-nav-search{box-sizing:border-box;width:100%;border:1px solid ${tokens.border};border-radius:${tokens.radiusMd}px;padding:9px 10px;font:inherit;font-size:12px;background:${tokens.bgElevated};color:${tokens.text}}
.cm-nav-threads{flex:1;min-height:80px;overflow-y:auto;margin-top:4px}
.cm-nav-thread-row{display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:center;min-width:0}
.cm-nav-thread{min-width:0;min-height:38px;color:${tokens.textSecondary};gap:4px;padding-inline-end:4px}
.cm-thread-id{flex-shrink:0;cursor:copy;font:500 11px/1.3 ${tokens.fontMono};min-height:28px;box-sizing:content-box;width:9ch;padding:0 5px;border:0;border-radius:${tokens.radiusMd}px;color:${tokens.textMuted};background:transparent;white-space:nowrap}
.cm-thread-id:is(:hover,:focus-visible,[data-copied="true"]){color:${tokens.accentText};background:${tokens.accentSoft}}
.cm-thread-id[data-copied="false"]{color:${tokens.danger}}
.cm-nav-thread-row button:focus-visible{outline-offset:-2px}
.cm-nav-thread>span:first-child{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1}
.cm-nav-item[aria-current="true"],.cm-nav-thread[aria-current="page"]{background:${tokens.navSelected};color:${tokens.text};font-weight:500}
.cm-nav-running{color:${tokens.success};font-size:20px}
.cm-nav-empty{font-size:12px;color:${tokens.textSecondary};padding:8px}
.cm-nav-settings{margin-top:12px;border-top:1px solid ${tokens.border};border-radius:0;padding-top:14px}
.cm-icon-button{display:inline-flex;align-items:center;justify-content:center;min-width:32px;min-height:32px;border:0;background:transparent;color:${tokens.textSecondary};border-radius:${tokens.radiusMd}px;cursor:pointer;font-size:18px}
.cm-task-title{font-size:13px;font-weight:500;min-width:0;flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;padding-left:8px}
.cm-task-relationship{display:flex;align-items:center;gap:8px;flex:1;min-width:0;padding-left:8px}
.cm-parent-task-button{flex-shrink:0;min-height:32px;padding:4px 8px;border:1px solid ${tokens.border};border-radius:${tokens.radiusMd}px;background:transparent;color:${tokens.text};font:inherit;font-size:12px;cursor:pointer;white-space:nowrap}
.cm-parent-task-button:hover:not(:disabled){background:${tokens.bgHover}}
.cm-parent-task-button:disabled{color:${tokens.textSecondary};opacity:.65;cursor:not-allowed}
.cm-task-relationship-labels{display:flex;flex-direction:column;min-width:0;flex:1;gap:2px}
.cm-parent-task-title,.cm-child-task-title{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12px}
.cm-parent-task-title{color:${tokens.textSecondary}}
.cm-child-task-title{font-weight:500}
.cm-parent-task-status{font-size:11px;color:${tokens.textSecondary}}
.cm-chat-content,.cm-composer-dock{width:100%;max-width:740px;margin-left:auto;margin-right:auto;box-sizing:border-box}
.cm-composer-dock{padding:12px 20px max(18px,env(safe-area-inset-bottom))!important}
.cm-key-hint{font-size:11px;color:${tokens.textMuted};white-space:nowrap}
@media(max-width:374px){.cm-key-hint{display:none}}
.cm-speaker{display:flex;align-items:center;gap:7px;color:${tokens.textSecondary};font-size:12px;font-weight:600;line-height:1.4;margin:0 0 4px}
.cm-latest{align-self:center;position:absolute;bottom:6px;z-index:1;display:flex;align-items:center;gap:6px;background:${tokens.bgElevated};color:${tokens.text};font:inherit;font-size:12px;cursor:pointer;padding:7px 13px;border:1px solid ${tokens.borderStrong};border-radius:24px;box-shadow:${tokens.shadowSm}}
.cm-composer-actions{display:flex;align-items:center;gap:8px;min-width:0}
.cm-composer-actions:has(.cm-cruise-revoke){flex-wrap:wrap;justify-content:flex-end}
@media(max-width:350px){.cm-composer-actions:has(.cm-cruise-revoke){gap:3px}}
.cm-voice-cancel{flex-shrink:0;min-height:32px;padding:4px 8px;border:1px solid ${tokens.borderStrong};border-radius:${tokens.radiusMd}px;background:transparent;color:${tokens.text};font:inherit;font-size:12px;cursor:pointer;white-space:nowrap}
.cm-voice-cancel:hover{background:${tokens.bgHover}}
.cm-composer-capsule:focus-within{border-color:${tokens.actionPrimary}!important;box-shadow:0 0 0 2px ${tokens.userBubbleBg}!important}
.cm-workspace button:focus-visible,.cm-workspace [role="button"]:focus-visible,.cm-workspace input:focus-visible,.cm-workspace textarea:focus-visible,[role="dialog"] button:focus-visible,[role="dialog"] input:focus-visible{outline:2px solid ${tokens.accent};outline-offset:3px}
.cm-workspace button:disabled{cursor:not-allowed}
.cm-settings-panel{width:min(780px,100vw - 32px)!important;max-height:88dvh!important;border-radius:${tokens.radiusSheet}px!important;box-shadow:${tokens.shadowLg}}
.cm-settings-header{padding:10px 20px!important;gap:12px}
.cm-settings-header h2{margin:0;font-size:18px;letter-spacing:-.02em}
.cm-settings-header .cm-icon-button{font-size:15px!important;min-width:36px}
.cm-settings-header .cm-synced{margin-left:auto;display:inline-flex;align-items:center;gap:6px;color:${tokens.textMuted};font-size:12px;white-space:nowrap}
.cm-settings-header .cm-synced:before{content:"";width:7px;height:7px;border-radius:50%;background:${tokens.success}}
.cm-settings-panel :is(button,select,input,textarea){font-family:${tokens.font}}
.cm-settings-panel :is(button,select){cursor:pointer}
.cm-settings-panel :is(button,select):disabled{cursor:default}
.cm-settings-panel .cm-settings-header button:focus-visible{outline-offset:0;outline-width:2px}
.cm-settings-panel button:not(:disabled):active{transform:none}
.cm-settings-panel .cm-settings-group{font-size:12px;letter-spacing:.025em;font-weight:550;color:${tokens.textMuted};margin:14px 2px 8px}
.cm-settings-nav-list>div:first-child .cm-settings-group{margin-top:0}
.cm-category-icon{display:inline-flex;align-items:center;justify-content:center;color:${tokens.textSecondary};flex:none}
.cm-settings-shortcuts{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px;margin:12px 0 18px}
.cm-settings-shortcuts button{display:flex;align-items:center;justify-content:center;gap:8px;border:1px solid ${tokens.border};border-radius:10px;font-size:13px;color:${tokens.textSecondary};padding:10px;background:${tokens.bg};min-width:0}
.cm-settings-shortcuts .cm-model-shortcut{grid-column:1/-1;padding:14px;gap:10px;text-align:left;background:${tokens.accentSoft};border-color:transparent;color:${tokens.accentText};border-radius:13px}
.cm-model-shortcut>span{display:grid;gap:4px;flex:1;min-width:0}
.cm-model-shortcut strong{font-size:14px;color:${tokens.text};font-weight:600}
.cm-model-shortcut>span>span{font-size:12px;overflow-wrap:anywhere;line-height:1.4}
.cm-model-shortcut small{font-size:11px;flex:none;color:${tokens.warningText};padding:3px 7px;background:${tokens.warningSoft};border-radius:6px}
.cm-model-shortcut small[data-ready=true]{color:${tokens.textSecondary};background:${tokens.bg}}
.cm-settings-shortcuts button:hover{border-color:${tokens.accent};color:${tokens.accentText}}
.cm-settings-body{padding:8px 24px 24px!important}
.cm-template-controls{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,268px),1fr));gap:8px 16px;align-items:center;margin-bottom:8px}
.cm-context-panel[data-panel=packs] .cm-template-filter[aria-pressed=false]{border-color:transparent!important}
.cm-context-panel[data-panel=packs] .cm-template-filter[aria-pressed=true]{color:${tokens.accentText}!important;background:${tokens.bgElevated}!important}
.cm-context-panel[data-panel=packs]{max-height:min(54dvh,530px,calc(100dvh - 295px))!important;background:${tokens.bgElevated}!important}
@media(max-height:410px){.cm-context-panel[data-panel=packs]{max-height:26dvh!important}}
.cm-context-panel[data-panel=packs] :is(button,summary):not(:disabled):hover{filter:brightness(.94)}
.cm-context-panel[data-panel=packs] :is(button,summary):focus-visible{outline:2px solid ${tokens.accent};outline-offset:2px}
.cm-context-panel[data-panel=packs] button:disabled{opacity:.6;cursor:default!important}
.cm-context-panel{max-height:min(36dvh,360px)!important;margin:0 16px;border:1px solid ${tokens.border};border-radius:${tokens.radiusLg}px;box-shadow:${tokens.shadowSm}}
.cm-history-group{flex:1;border:0;background:transparent;color:inherit;font:inherit;text-align:left;min-height:32px;cursor:pointer;padding:4px 0}
.cm-workbench-launch{gap:5px;font-size:12px;white-space:nowrap;padding:0 5px}
.cm-workspace-layered .cm-navigation-toggle>span,.cm-workspace-layered .cm-workbench-label{display:none}
.cm-workspace-layered .cm-task-title{padding-inline:4px;font-size:13px}
@media(max-width:380px){.cm-workbench-prefix,.cm-navigation-toggle span{display:none}.cm-status-rail{column-gap:3px!important;padding-inline:6px!important}}
.cm-navigation-toggle{gap:4px;flex-shrink:0}
.cm-header-new{flex-shrink:0}
.cm-history-panel{max-width:720px;margin:0 auto}
.cm-history-panel button:focus-visible,.cm-history-panel [role="button"]:focus-visible{outline:2px solid ${tokens.accent};outline-offset:-2px}
@media(min-width:760px){.cm-status-rail{padding:8px 22px!important;border-bottom:1px solid ${tokens.border}!important}.cm-chat-scroll{padding:28px 32px!important}.cm-composer-dock{padding-bottom:24px!important}}
@media(max-width:759px){.cm-workspace{flex-direction:column;height:100dvh;overflow:hidden}.cm-workspace .cm-navigation,.cm-workspace-layered .cm-navigation{flex-shrink:1;width:100%;height:auto;max-height:30dvh;min-height:0;overflow:auto}.cm-shell-column{flex:1;min-height:0}.cm-task-title{font-size:12px}.cm-composer-dock{padding:8px 12px 12px!important}.cm-settings-panel{align-self:flex-end;width:100%!important;max-height:90dvh!important;border-radius:16px 16px 0 0!important}.cm-settings-header{padding:16px!important}.cm-settings-body{padding:8px 16px 16px!important}}
@media(max-height:560px){.cm-context-panel{max-height:26vh!important}.cm-composer-dock{padding-top:4px!important;padding-bottom:6px!important}.cm-navigation{padding-top:10px}.cm-nav-brand{padding-bottom:8px}.cm-nav-resources{margin-bottom:4px}.cm-nav-new{margin-bottom:2px}}
/* Shared R3/R4 navigation across side panel, popout and work center. */
.cm-recovery-note{font-size:12px;color:${tokens.textMuted};padding:8px 14px;margin:0}
.cm-rail-connected{width:16px!important;order:-1}
.cm-status-rail>.cm-navigation-toggle{order:-2}
.cm-rail-connected>span{box-shadow:none!important}
.cm-settings-body select,.cm-settings-body input:not([type=checkbox],[type=radio],[type=range],[type=color],[type=file]){background-color:${tokens.bgElevated}}
.cm-settings-body :is(input,textarea)::placeholder,.cm-composer-capsule textarea::placeholder{color:${tokens.textMuted};opacity:.9}
.cm-settings-body :is(input,textarea,select):focus-visible{outline:2px solid ${tokens.accent};outline-offset:1px}
.cm-settings-panel .cm-settings-header .cm-settings-back{font-weight:500}
@media(max-width:355px){.cm-settings-header .cm-synced{font-size:0;gap:0}}
.cm-settings-nav-copy .cm-settings-nav-current{font-size:12px}
.cm-settings-panel .cm-settings-nav-row{font-family:${tokens.font}}
.cm-settings-panel .cm-native-chat>.cm-native-chat-actions{align-items:center}
.cm-settings-panel .cm-native-chat .cm-native-chat-configure:hover:not(:disabled){filter:brightness(.96)}
.cm-status-rail .cm-icon-button,.cm-status-rail button[aria-label="更多工具与设置"]{color:${tokens.textSecondary}!important}
.cm-status-rail .cm-task-title{font-weight:600;font-size:14px}
.cm-status-rail button:focus-visible,.cm-composer-dock button:focus-visible{outline:2px solid ${tokens.accent};outline-offset:1px}
.cm-chat-toolbar{display:flex;align-items:center;justify-content:space-between;gap:4px;padding:0 0 6px}
.cm-chat-toolbar button:hover,.cm-composer-actions button[aria-label="添加文件或图片"]:not(:disabled):hover{background:${tokens.bgHover}!important}
.cm-chat-model{font:inherit;display:inline-flex;align-items:center;gap:6px;padding:5px 7px;font-weight:500;color:${tokens.textSecondary};background:transparent;border:0;border-radius:8px;cursor:pointer;min-width:88px;max-width:65%;font-size:13px;min-height:32px}
.cm-chat-model svg{color:${tokens.accent};flex-shrink:0}
.cm-chat-model span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.cm-chat-model small{color:${tokens.warningText};white-space:nowrap}
.cm-first-conversation{font-size:13px;margin:0 auto 6px;color:${tokens.accentText};background:${tokens.accentSoft};padding:6px 16px}
@media(max-width:355px){.cm-rail-connected{position:absolute;width:1px!important;overflow:hidden;clip-path:inset(50%)}.cm-status-rail{column-gap:0!important}}
@media(max-height:580px){[data-testid^="empty-state-"]>img{width:39px;height:39px}[data-testid^="empty-state-"] .invite-row{padding-block:9px!important}}
.cm-workspace-r3 .cm-sidebar-navigation{flex:none;min-height:0}
.cm-workspace-r3 .cm-sidebar-navigation[hidden]{display:none}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation{max-height:28dvh;overflow:auto;border-bottom:1px solid ${tokens.border}}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-navigation{border-bottom:0;padding:8px 12px;gap:4px 8px}
/* Keep the project summary beside New Chat while its expanded controls use the full width. */
@supports selector(details::details-content){
  .cm-workspace-layered .cm-navigation{display:grid;grid-template-columns:minmax(0,1fr) auto}
  .cm-workspace-layered .cm-navigation>:not(.cm-nav-new,.cm-projects),.cm-workspace-layered .cm-projects::details-content{grid-column:1/-1}
  .cm-workspace-layered .cm-navigation>.cm-projects{display:contents}
  .cm-workspace-layered .cm-navigation>.cm-projects>summary{align-self:center}
}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-nav-brand{padding:0 8px}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-nav-new{margin-bottom:0}
/* Fit search and both project filters above the recent rows in the 28dvh disclosure. */
.cm-workspace-layered .cm-nav-conversation-body:not([hidden]){display:grid;grid-template-columns:minmax(0,1fr) auto;column-gap:8px}
.cm-workspace-layered .cm-nav-conversation-body>:not(.cm-nav-search,.cm-nav-project-filter){grid-column:1/-1}
.cm-workspace-layered .cm-nav-conversation-body .cm-nav-project-filter{padding:0}
.cm-workspace-layered .cm-nav-conversation-body .cm-nav-project-filter button[aria-pressed=true]{background:${tokens.navSelected};color:${tokens.accentText};border-radius:${tokens.radiusMd}px}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-nav-search{min-width:0;padding-block:6px}
.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-nav-collapse,.cm-workspace-r3.cm-workspace-layered .cm-sidebar-navigation .cm-nav-thread{min-height:32px}
.cm-workspace-r3 .cm-sidebar-navigation .cm-session-location{display:block;padding:0 8px}
.cm-workspace-r3.cm-workspace-layered .cm-navigation{max-height:none}
.cm-workspace-r3 .cm-nav-search-label{position:relative;display:flex;align-items:center;color:${tokens.textMuted};font-size:13px}
.cm-nav-search-label svg{position:absolute;left:14px;pointer-events:none}
.cm-nav-search-label .cm-nav-search{padding-inline-start:34px;font-size:13px}
.cm-navigation :is(.cm-projects,.cm-nav-tools)>summary{display:flex;align-items:center;gap:10px;list-style:none;padding:6px 10px;font-size:13px;color:${tokens.textSecondary};box-sizing:border-box}
.cm-navigation :is(.cm-projects,.cm-nav-tools)>summary::-webkit-details-marker{display:none}
.cm-navigation :is(.cm-projects,.cm-nav-tools)>summary::before{content:"";width:6px;height:6px;border-right:1.5px solid currentColor;border-bottom:1.5px solid currentColor;transform:rotate(-45deg)}
.cm-navigation :is(.cm-projects,.cm-nav-tools)[open]>summary::before{transform:rotate(45deg)}
.cm-navigation .cm-projects{padding-block:0;border-bottom:0}
.cm-navigation .cm-nav-tools{margin:0}
.cm-navigation .cm-nav-section{padding-inline:8px 2px}
.cm-workspace-r3 .cm-nav-thread:disabled{opacity:.65}
.cm-workspace-r3 .cm-shell-layers{display:flex;flex-direction:column}
.cm-workspace-r3:not(.cm-workspace-layered) .cm-thread-manager-trigger,.cm-workspace-r3 .cm-rail-brand{display:none!important}
.cm-workspace-layered .cm-thread-manager-trigger{width:32px!important}
.cm-workspace-layered .cm-thread-manager-trigger span{display:none}
.cm-workspace-r3 .cm-nav-tools{border-top:0}
.cm-workspace-r3 .cm-nav-tools .cm-nav-resources{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));margin:0;padding:2px 0 8px;gap:2px}
.cm-workspace-r3 .cm-nav-tools :is([role=group],.cm-resource-group){display:contents}
.cm-workspace-r3 .cm-nav-resources .cm-nav-item{min-height:28px;padding:5px 6px}
.cm-workspace-r3[data-navigation-mode="resident"] .cm-navigation-toggle[aria-expanded="true"] span{display:none}
.cm-workspace-r3 .cm-nav-settings{margin-top:auto}
.cm-session-location{flex:none;display:flex;align-items:baseline;justify-content:space-between;gap:8px;padding:0 16px;font-size:12px;color:${tokens.textSecondary}}
.cm-session-location p{margin:0;padding:7px 0}
.cm-session-location details{margin-left:auto}
.cm-session-location button,.cm-session-location summary{font:inherit}
.cm-session-location summary{cursor:pointer}
.cm-thread-manager-mount:empty,.cm-workspace-r3 .cm-shell-layers:has(~ .cm-thread-manager-mount:not(:empty)),.cm-workspace-r3 .cm-thread-manager-mount:not(:empty) ~ .cm-shell-bottom{display:none}
.cm-thread-manager-mount:not(:empty){display:flex;flex:1;min-height:0;overflow:hidden}
.cm-workspace-r3 .cm-thread-manager-mount .cm-history-panel{position:relative!important;inset:auto!important;z-index:auto!important;flex:1;max-height:none!important;border:0!important;border-radius:0!important;box-shadow:none!important;background:${tokens.bg}!important}
@media(prefers-reduced-motion:reduce){.cm-workspace *{animation:none!important;transition:none!important;scroll-behavior:auto!important}}

.cm-settings-panel{width:min(980px,100vw - 32px)!important;height:88dvh;max-height:88dvh!important}
.cm-sr-only{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap;border:0}
.cm-settings-content{display:flex;flex-direction:column;flex:1;min-height:0}
.cm-settings-save-scope{font-size:11px;color:${tokens.textSecondary};line-height:1.5}
.cm-settings-panel button{min-height:36px}
.cm-settings-page-heading h3:focus-visible,.cm-settings-panel button:focus-visible,.cm-settings-panel select:focus-visible,.cm-settings-panel summary:focus-visible{outline:2px solid ${tokens.accent};outline-offset:3px}
.cm-settings-layout{display:flex;flex:1;min-height:0;overflow:hidden}
.cm-settings-nav{box-sizing:border-box;width:172px;flex-shrink:0;padding:16px 10px;background:${tokens.bgMuted};border-right:1px solid ${tokens.border};overflow-y:auto}
.cm-settings-nav button{display:flex;align-items:center;gap:10px;width:100%;min-height:40px;padding:10px 12px;margin:2px 0;border:0;border-radius:8px;background:transparent;color:${tokens.textSecondary};font:inherit;font-size:13px;text-align:left;cursor:pointer}
.cm-settings-nav button[aria-current="page"]{background:${tokens.navSelected};color:${tokens.text};font-weight:600}
.cm-settings-nav button:hover{background:${tokens.bgHover}}
.cm-settings-layout .cm-settings-body{flex:1;min-width:0;padding:20px 28px 28px!important;overflow:auto}
.cm-settings-page-heading{padding:0 0 14px;margin-bottom:16px;border-bottom:1px solid ${tokens.border}}
.cm-settings-page-title{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
.cm-settings-page-heading h3{font-size:20px;font-weight:600;letter-spacing:-.03em;margin:0 0 8px}
.cm-settings-page-heading p{font-size:12px;line-height:1.7;color:${tokens.textSecondary};margin:8px 0 0}
.cm-settings-status{display:flex;gap:8px;flex-wrap:wrap;padding:0 24px 8px}
.cm-settings-status:has(> .cm-sr-only:only-child){padding:0}
.cm-settings-status button{background:${tokens.warningSoft};color:${tokens.text};border:1px solid ${tokens.border};border-radius:8px;padding:6px 10px;min-height:36px;font:inherit;font-size:12px;cursor:pointer}
.cm-settings-home{max-width:760px;margin-inline:auto}
.cm-settings-home [data-results=true]~*{display:none}
.cm-settings-home [data-settings-match]{border:1px solid ${tokens.border}!important;min-height:46px!important}
.cm-settings-home [data-settings-match]:hover{background:${tokens.accentSoft}}
.cm-settings-home [data-settings-match] strong{min-width:0;overflow-wrap:anywhere}
.cm-settings-nav-row .cm-settings-arrow{flex:none}
.cm-settings-header button,.cm-settings-header h2{line-height:1.4}
.cm-settings-panel .cm-settings-page-heading p{margin-top:5px}
.cm-settings-panel .cm-settings-page-heading h3{margin-bottom:0}
.cm-settings-page-heading .cm-settings-page-title{gap:8px}
.cm-composer-dock:has(.cm-chat-toolbar[data-idle-offline=true]){display:none!important}

.cm-settings-home-status{padding:0 0 12px}
.cm-settings-connection-status,.cm-settings-note,.cm-settings-connection-details{font-size:12px;line-height:1.6;color:${tokens.textSecondary}}
.cm-settings-note{overflow-wrap:anywhere}
.cm-settings-connection-details{display:grid;grid-template-columns:auto 1fr;gap:6px 14px;margin:0}
.cm-settings-connection-details dd{margin:0;color:${tokens.text}}
.cm-settings-categories,.cm-settings-nav-list{display:grid;gap:8px}
.cm-settings-categories{grid-template-columns:repeat(2,minmax(0,1fr));gap:0 16px}
.cm-settings-nav-copy{flex:1;min-width:0;overflow-wrap:anywhere}
.cm-settings-categories .cm-settings-nav-row{border:none;min-height:60px!important;gap:12px;border-radius:10px;padding:10px 8px}
.cm-settings-categories .cm-category-icon{width:34px;height:34px;border-radius:10px;background:${tokens.bgMuted}}
.cm-settings-categories .cm-settings-nav-row:hover .cm-category-icon{background:${tokens.accentSoft};color:${tokens.accent}}
.cm-settings-categories .cm-settings-nav-description{margin-top:2px}
.cm-settings-categories .cm-settings-nav-row strong{font-size:14px;font-weight:550}
.cm-settings-nav-row{display:flex;align-items:center;justify-content:space-between;width:100%;gap:12px;min-height:56px!important;padding:10px 12px;border:1px solid ${tokens.border};border-radius:8px;background:${tokens.bg};color:${tokens.text};text-align:left;font:inherit;cursor:pointer;overflow-wrap:anywhere}
.cm-settings-nav-row:hover{background:${tokens.bgHover}}
.cm-settings-nav-row strong{font-size:13px;font-weight:600}
.cm-settings-nav-current,.cm-settings-nav-description{display:block;font-size:12px;line-height:1.5;margin-top:3px}
.cm-settings-nav-description{color:${tokens.textSecondary}}
.cm-settings-nav-current{color:${tokens.accentText}}
.cm-settings-arrow{color:${tokens.textMuted};font-size:18px}
.cm-settings-back,.cm-settings-text-link{background:transparent;color:${tokens.accentText};border:0;padding:4px 0;font:inherit;font-size:12px;cursor:pointer;text-align:left}
.cm-settings-back{margin:0;display:flex;align-items:center;font-size:13px;gap:4px;min-width:0}
.cm-settings-back span{font-size:17px;margin-inline-end:4px}
.cm-settings-body [hidden],.cm-settings-nav[hidden]{display:none}
.cm-settings-footer{flex-wrap:wrap;padding:12px 24px!important;gap:8px!important;flex-shrink:0;max-height:32dvh;overflow:auto}
.cm-settings-footer>div{min-width:0;overflow-wrap:anywhere}
.cm-settings-footer[data-busy=false]:has(>.cm-settings-save:disabled:only-of-type):has(>div>.cm-settings-save-scope:only-child){display:none!important}
.cm-settings-footer button{min-height:36px}
.cm-settings-footer .cm-settings-save{background:${tokens.actionPrimary}!important;color:${tokens.actionInk}!important}
.cm-settings-body input,.cm-settings-body select,.cm-settings-body textarea{max-width:100%;box-sizing:border-box}
@media(max-width:759px){.cm-settings-header{padding:7px 14px!important}.cm-settings-panel{height:100dvh;max-height:100dvh!important;width:100%!important;border-radius:0!important}.cm-settings-panel .cm-settings-header h2{font-size:17px}.cm-settings-layout{flex-direction:column}.cm-settings-nav{display:none}.cm-settings-categories{grid-template-columns:minmax(0,1fr)}.cm-settings-layout .cm-settings-body{padding:16px!important}.cm-settings-status{padding:0 16px 8px}.cm-settings-home-status{padding:0 0 12px}.cm-settings-page-heading h3{font-size:18px}.cm-settings-footer{padding:10px 16px!important}}
.cm-settings-body input:not([type="checkbox"]):not([type="radio"]):not([type="range"]),.cm-settings-body select{min-height:36px}

.cm-nav-manage{border:0;background:transparent;color:${tokens.textSecondary};font:inherit;font-size:12px;padding:6px;cursor:pointer}
.cm-nav-project-filter{display:flex;gap:4px;padding:0 4px 4px}.cm-nav-project-filter button{border:0;background:transparent;color:${tokens.textSecondary};font:inherit;font-size:12px;min-height:32px;padding:4px 8px;cursor:pointer}.cm-nav-project-filter button[aria-pressed="true"]{color:${tokens.text};font-weight:600}
.cm-thread-manager-trigger{width:auto!important;gap:5px;padding:0 5px;font-size:12px;white-space:nowrap}
.cm-history-panel{display:block!important;overflow-y:auto!important;overscroll-behavior:contain}
.cm-thread-management-header{flex-wrap:wrap;flex-shrink:0}
.cm-thread-management-views{flex-wrap:wrap;flex:1}
.cm-thread-management-views button{flex:1;white-space:nowrap}
.cm-history-menu button{flex-shrink:0}
.cm-history-menu button:enabled:is(:focus-visible,:hover){background:${tokens.accentSoft};color:${tokens.accentText}}
.cm-history-panel .cm-thread-management-header{padding:0 12px 6px!important;border-bottom:0!important}
.cm-history-panel .cm-thread-management-views button{font-size:12px!important}
.cm-thread-management-list{min-height:120px;overflow:visible!important;max-height:none!important}
.cm-thread-management-actions{display:flex;gap:6px;flex-wrap:wrap;padding:10px 12px;border-bottom:1px solid ${tokens.border};flex-shrink:0}
.cm-thread-cleanup{flex-shrink:0}
.cm-thread-selection-bar{position:sticky;bottom:0;z-index:2;background:${tokens.bgElevated};box-shadow:0 -2px 8px rgba(0,0,0,.04);flex-wrap:wrap;gap:8px}
.cm-history-panel button{min-height:32px}
.cm-thread-management-views button[aria-pressed="true"]{background:${tokens.navSelected};color:${tokens.text};font-weight:600}
.cm-thread-mutation-notice{padding:10px 12px;font-size:12px;line-height:1.6;background:${tokens.bgMuted};color:${tokens.textSecondary};overflow-wrap:anywhere}
.cm-thread-mutation-notice button{display:block;font:inherit;padding:4px 8px;margin-top:6px;background:${tokens.bg};border:1px solid ${tokens.border};border-radius:6px;cursor:pointer}
.cm-delete-preview{padding-left:18px;margin:8px 0;font-size:12px;line-height:1.7;overflow-wrap:anywhere}.cm-delete-preview span{color:${tokens.textMuted}}
.cm-thread-management-actions button,.cm-thread-editor button{font:inherit;font-size:12px;min-height:32px;border:1px solid ${tokens.border};border-radius:8px;padding:6px 9px;background:${tokens.bgMuted};color:${tokens.text};cursor:pointer}
.cm-thread-management-actions button:disabled,.cm-thread-editor button:disabled{opacity:.5;cursor:not-allowed}
@media(max-height:600px){.cm-thread-management-title{padding:4px 10px!important}.cm-thread-management-header{padding:4px 10px!important}.cm-thread-management-actions{padding:4px 10px;gap:4px}.cm-thread-management-actions button{padding:4px 6px;white-space:nowrap}}
.cm-thread-management-help{font-size:12px;line-height:1.6;color:${tokens.textSecondary};padding:0 12px}
.cm-thread-editor{padding:16px;display:flex;flex-direction:column;gap:10px;border-bottom:1px solid ${tokens.border};background:${tokens.bgMuted}}
.cm-thread-editor label{display:flex;flex-direction:column;gap:6px;font-size:12px}.cm-thread-editor input{box-sizing:border-box;width:100%;min-width:0;border:1px solid ${tokens.border};border-radius:8px;padding:8px;font:inherit;background:${tokens.bg}}
.cm-thread-editor p{font-size:12px;line-height:1.5;margin:0;color:${tokens.textSecondary};overflow-wrap:anywhere}.cm-thread-editor [role="alert"]{color:${tokens.danger}}.cm-thread-editor-actions{display:flex;justify-content:flex-end;gap:8px}
@media(max-width:759px){.cm-status-rail{flex-wrap:wrap}.cm-task-relationship{flex-basis:100%;order:1;padding:6px 0 0}.cm-thread-manager-trigger{min-height:32px}.cm-thread-management-header{align-items:flex-start!important}}
@media(max-width:520px){.cm-thread-row{flex-wrap:wrap}.cm-thread-row:not(.cm-thread-selecting) .cm-thread-row-content{flex-basis:100%!important}.cm-rail-brand{display:none}}
.cm-thread-tag-origin{font-size:10px;opacity:.8}
`
