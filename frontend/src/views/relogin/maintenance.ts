import type { MaintenanceAction, MaintenanceView, MaintenanceWorkspace, ReloginEntry, TotpProgress } from '@/api/modules/relogin'
import { processingStatus } from './presentation'

export const maintenanceLabels: Record<MaintenanceAction, string> = {
  edit_material: '修改本地登录资料',
  check_session: '检测会话',
  devices: '设备与会话',
  workspaces: '工作区',
  security: '安全状态',
  revoke_device: '退出设备',
  logout_all: '退出全部设备',
  logout_and_relogin: '退出并重登',
  authorize: '重新授权',
  force_login: '密码与 2FA 重登',
  switch_workspace: '切换并授权',
  prepare_totp: '准备新 2FA',
  activate_totp: '激活新 2FA',
  disable_totp: '停用当前 2FA',
  rotate_totp: '更换 2FA',
}
export function sessionLabel(row: ReloginEntry) {
  return ({ valid: '有效', expired: '已失效', absent: '未建立' } as Record<string, string>)[row.maintenance?.sessionState ?? ''] ?? '未检测'
}
// Older servers replaced both successful and failed reads with the same text.
export function legacySecurityRead(action: MaintenanceAction | null | undefined, message: string) {
  return action === 'security' && message === '已读取状态，上次维护结果仍需核实'
}
export function maintenanceMessage(view?: MaintenanceView) {
  if (!view)
    return ''
  return legacySecurityRead(view.action, view.message) ? '上次核对结果未保留' : view.message
}
export const rotationSteps = [
  { key: 'security', label: '核对安全状态' },
  { key: 'disable_totp', label: '停用当前 2FA' },
  { key: 'prepare_totp', label: '准备新密钥' },
  { key: 'activate_totp', label: '激活并更新资料' },
] as const

export function rotationProgress(view?: MaintenanceView) {
  if (view?.action !== 'rotate_totp' || !view.totpProgress)
    return null
  const { state, totpProgress: progress } = view
  const index = rotationSteps.findIndex(item => item.key === progress.step)
  const step = rotationSteps[index]
  const snapshot = { progress, index, state }
  if (state === 'queued')
    return { ...snapshot, label: '更换 2FA 排队中', tone: 'text-cp-text-secondary' }
  if (state === 'running' && step)
    return { ...snapshot, label: `正在${step.label}`, tone: 'text-cp-info-text' }
  if (state === 'succeeded' && progress.step === 'activate_totp')
    return { ...snapshot, label: '2FA 已更换，资料已更新', tone: 'text-cp-success-text' }
  if (state === 'uncertain')
    return { ...snapshot, label: `${step?.label ?? '更换 2FA'} · 待核实`, tone: 'text-cp-warning-text' }
  if (state === 'failed')
    return { ...snapshot, label: `${step?.label ?? '更换 2FA'}失败`, tone: 'text-cp-error-text' }
  if (state === 'cancelled')
    return { ...snapshot, label: '更换 2FA 已取消', tone: 'text-cp-text-secondary' }
  return null
}

export function rotationTime(progress: TotpProgress, now: number) {
  const start = Date.parse(progress.startedAt ?? progress.queuedAt)
  const end = progress.finishedAt ? Date.parse(progress.finishedAt) : now
  const seconds = Math.max(0, Math.floor((end - start) / 1000))
  if (!Number.isFinite(seconds))
    return ''
  const parts = [Math.floor(seconds / 60) % 60, seconds % 60]
  if (seconds >= 3600)
    parts.unshift(Math.floor(seconds / 3600))
  return `${progress.startedAt ? '用时' : '排队'} ${parts.map(value => String(value).padStart(2, '0')).join(':')}`
}

function securityStatusStale(view: MaintenanceView) {
  if (view.securityStatusStale)
    return true
  if (view.action === 'security')
    return view.state !== 'succeeded'
  if (view.action !== 'rotate_totp')
    return false
  // Older snapshots did not carry a freshness flag.
  if (view.totpProgress)
    return view.totpProgress.step === 'security'
  return view.state === 'failed' && (!view.totpIssue || view.totpIssue.step === 'security')
}

export function confirmedTotpEnabled(view?: MaintenanceView) {
  return !view || securityStatusStale(view) ? null : view.totpEnabled
}
export function totpStatusLabel(view?: MaintenanceView) {
  if (view?.uncertain && !(view.action === 'security' && view.state === 'succeeded'))
    return '待核实'
  const enabled = confirmedTotpEnabled(view)
  return enabled == null ? '未确认' : enabled ? '已启用' : '未启用'
}
export function passwordStatusLabel(view?: MaintenanceView) {
  if (!view || securityStatusStale(view) || view.passwordEnabled == null)
    return '未核对'
  return view.passwordEnabled ? '已设置' : '未设置'
}
export function maintenanceBusy(row: ReloginEntry) {
  if (row.emailVerification)
    return true
  return !!row.maintenance?.recoveryRunning || ['queued', 'running'].includes(row.team?.batch?.status ?? '') || ['queued', 'running'].includes(row.maintenance?.state ?? '') || ['queued', 'running', 'pushing'].includes(row.status)
}
export function rotatingTotp(row: ReloginEntry) {
  return row.maintenance?.action === 'rotate_totp' && ['queued', 'running'].includes(row.maintenance.state)
}
export function recentOperationAt(row: ReloginEntry) {
  return [row.lastAttemptAt || row.lastReloginAt, row.maintenance?.checkedAt, row.lastActivity?.startedAt]
    .filter((value): value is string => !!value)
    .sort((left, right) => Date.parse(right) - Date.parse(left))[0]
}
export function recentOperation(row: ReloginEntry) {
  if (row.lastActivity?.operation && recentOperationAt(row) === row.lastActivity.startedAt)
    return maintenanceLabels[row.lastActivity.operation]
  const maintenance = row.maintenance
  if (maintenance?.action && maintenance.checkedAt && recentOperationAt(row) === maintenance.checkedAt)
    return maintenanceLabels[maintenance.action]
  return row.lastAttemptAt ? '获取凭据' : '—'
}

export function matchesMaintenanceStatus(row: ReloginEntry, status: string) {
  if (!status)
    return true
  if (status === 'email_verification')
    return row.emailVerification?.state === 'waiting'
  if (status === 'queued' && row.maintenance?.state === 'queued')
    return true
  if (status === 'active')
    return !!row.emailVerification || row.maintenance?.state === 'running' || ['running', 'pushing'].includes(row.status)
  if (status === 'needs_attention')
    return row.emailVerification?.state === 'waiting' || ['pending', 'awaiting_workspace'].includes(row.status) || Boolean(row.maintenance?.uncertain || row.maintenance?.pendingTotp || row.maintenance?.loginPaused)
  if (status === 'failed')
    return row.status === 'failed' || row.maintenance?.state === 'failed'
  return processingStatus(row).key === status
}

export function maintenanceResult(row: ReloginEntry) {
  if (row.emailVerification)
    return { label: ({ waiting: '待邮箱码', verifying: '正在验证邮箱码', resending: '正在重发邮箱码' })[row.emailVerification.state], tone: 'text-cp-warning-text' }
  if (row.maintenance?.recoveryRunning)
    return { label: '席位恢复执行中', tone: 'text-cp-primary' }
  const rotation = rotationProgress(row.maintenance)
  if (rotation && ['queued', 'running'].includes(rotation.state))
    return rotation
  if (['queued', 'running'].includes(row.maintenance?.state ?? ''))
    return { label: row.maintenance?.state === 'queued' ? '维护排队中' : '维护执行中', tone: 'text-cp-primary' }
  if (['queued', 'running', 'pushing'].includes(row.status))
    return processingStatus(row)
  if (rotation && row.maintenance?.checkedAt === recentOperationAt(row))
    return rotation
  if (row.maintenance?.uncertain)
    return { label: '结果待核实', tone: 'text-cp-warning' }
  if (row.lastActivity && recentOperationAt(row) === row.lastActivity.startedAt)
    return { label: row.lastActivity.result === 'succeeded' ? (row.lastActivity.operation === 'edit_material' ? '已保存' : '已完成') : ({ running: '执行中', cancelled: '已取消', awaiting_workspace: '待选择工作区' } as Record<string, string>)[row.lastActivity.result] ?? '失败', tone: row.lastActivity.result === 'succeeded' ? 'text-cp-success' : 'text-cp-error' }
  const maintenance = row.maintenance
  if (maintenance?.checkedAt && recentOperationAt(row) === maintenance.checkedAt) {
    const label = ({ running: '执行中', succeeded: '已完成', failed: '失败', cancelled: '已取消', awaiting_workspace: '待选择工作区' } as Record<string, string>)[maintenance.state]
    if (label)
      return { label, tone: maintenance.state === 'failed' ? 'text-cp-error' : 'text-cp-text-secondary' }
  }
  return processingStatus(row)
}

export function knownMaintenanceWorkspaces(row: ReloginEntry | null) {
  const known = new Map<string, MaintenanceWorkspace>()
  for (const workspace of row?.maintenance?.workspaces ?? []) {
    if (workspace.id && !known.has(workspace.id))
      known.set(workspace.id, workspace)
  }
  return [...known.values()]
}

export function queueDisabledReason(row: ReloginEntry, busy: boolean, paused: boolean) {
  if (row.emailVerification)
    return '请先完成当前邮箱验证或取消任务'
  if (row.maintenance?.recoveryRunning)
    return '席位恢复正在执行，请等待当前步骤结束'
  if (busy)
    return '正在提交操作，请稍候'
  if (paused)
    return '重登队列已暂停，可在维护设置中恢复'
  if (['queued', 'running'].includes(row.maintenance?.state ?? ''))
    return '账号维护正在执行，请等待完成或取消任务'
  if (row.maintenance?.uncertain || row.maintenance?.pendingTotp || row.maintenance?.totpEnabled === false)
    return '请先完成安全维护'
  return ({ queued: '已在重登队列中，等待执行', running: '正在重登，请等待完成或取消任务', pushing: '正在推送凭据，请等待完成' } as Record<string, string>)[row.status]
}
export function queueButtonLabel(row: ReloginEntry, paused: boolean) {
  if (row.maintenance?.recoveryRunning)
    return '维护中'
  if (['queued', 'running'].includes(row.maintenance?.state ?? ''))
    return '维护中'
  if (row.maintenance?.uncertain)
    return '待核实'
  return ({ queued: '排队中', running: '重登中', pushing: '推送中' } as Record<string, string>)[row.status] ?? (paused ? '队列已暂停' : '立即重登')
}
