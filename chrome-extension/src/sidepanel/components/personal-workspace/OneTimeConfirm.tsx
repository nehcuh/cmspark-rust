/** Shared one-request confirmation: the todo entry and the activity source list use the same words. */
export function oneTimeConfirm({ receiver, note, confirmLabel, busy, disabled, primary, onConfirm, onCancel }: {
  receiver?: string
  note: string
  confirmLabel: string
  busy: boolean
  disabled?: boolean
  primary?: boolean
  onConfirm: () => void
  onCancel: () => void
}) {
  return <div>
    <p role="status">接收方：{receiver || '当前处理目标'}。{note}</p>
    <button type="button" className={'cm-p-button' + (primary ? ' cm-p-primary' : '')} disabled={busy || disabled} onClick={onConfirm}>{confirmLabel}</button>
    <button type="button" className="cm-p-link" disabled={busy} onClick={onCancel}>取消</button>
  </div>
}

/** A target that cannot receive anything names its reason; it is never shown behind「接收方：」. */
export function unavailableTargetMessage(reason: string): string {
  return '当前处理目标不可用：' + reason + '。请先在「活动记录 → 设置应用与隐私」核对并保存处理目标。'
}
