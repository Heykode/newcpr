import type { ReloginEntry } from '@/api/modules/relogin'
import type { TeamAction, TeamStatus } from '@/api/modules/team-maintenance'
import { shortWorkspace } from '../relogin/presentation'

export const actionLabels: Record<TeamAction, string> = { refresh: '刷新成员与席位', scan_seats: '扫描临停席位', invite: '邀请并接受', request_join: '申请并批准', kick: '移出成员', leave: '子号退出', merge_personal: '个人空间合入团队', workspace_merge: '空间合并任务', auto_merge: '自动合并并保留成员', auto_merge_remove: '自动合并并移出成员' }
export const statusLabels: Record<TeamStatus, string> = { queued: '排队中', running: '执行中', succeeded: '成功', failed: '失败', uncertain: '待核实', cancelled: '已停止', waiting: '待确认' }
export function seatLabel(kind?: string | null) {
  return kind === 'default' ? 'Standard' : kind === 'prolite' ? 'Premium' : kind || '席位未知'
}
export function roleLabel(role: string) {
  if (['account-owner', 'owner'].includes(role))
    return '所有者'
  if (['admin', 'account-admin'].includes(role))
    return '管理员'
  return ['member', 'standard-user', 'user'].includes(role) ? '成员' : role || '角色未知'
}
export function workspaceName(name: string | null | undefined, id: string, plan?: string | null) {
  return [name?.trim() || '名称未提供', plan?.toUpperCase(), shortWorkspace(id)].filter(Boolean).join(' · ')
}
export function workspaceOptions(entry?: ReloginEntry) {
  return (entry?.maintenance?.workspaces ?? [])
    .filter(w => w.available && ['business', 'enterprise', 'edu', 'team'].includes(w.planType ?? ''))
    .map(w => ({ value: w.id, label: workspaceName(w.name, w.id, w.planType), description: shortWorkspace(w.id) === w.id ? undefined : w.id }))
}
export function toggleSelection(selected: Set<string>, ids: string[], checked: boolean) {
  const next = new Set(selected)
  for (const id of ids) {
    if (checked)
      next.add(id)
    else next.delete(id)
  }
  return next
}
