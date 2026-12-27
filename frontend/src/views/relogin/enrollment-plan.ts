import type { AccountCreateForm } from '../accounts/components/AccountCreateModal/model'
import type { EnrollmentCondition, EnrollmentQuotaRule, ReloginEntry } from '@/api/modules/relogin'

// Sample-data controls belong only to isolated development previews.
export const enrollmentPreview = import.meta.env.DEV && import.meta.env.VITE_ENROLLMENT_PREVIEW === '1'

const settingKeys = [
  'customName',
  'importTemplate',
  'qualityTemplate',
  'templateEgress',
  'enabled',
  'groupIds',
  'modelAccess',
  'proxyMode',
  'proxyId',
  'credentialProxyId',
  'egressMode',
  'requestProxySource',
  'weight',
  'concurrencyLimit',
  'rpmLimit',
  'purchaseAmount',
  'salePrice',
  'purchaseCycleStart',
] as const

export function enrollmentSettings(form: AccountCreateForm) {
  return Object.fromEntries(settingKeys.map(key => [key, form[key]])) as Pick<AccountCreateForm, typeof settingKeys[number]>
}

export type EnrollmentEntry = ReloginEntry
export const enrollmentLabels = { draft: '已存草稿', scheduled: '已定时', waiting_quota: '等待触发', quota_triggered: '已触发待执行', queued: '已排队', running: '入池中', failed: '执行失败', verification: '待人工处理', uncertain: '推送待确认', done: '入池安排已完成', completed_early: '已提前完成' }

export const conditionLabels: Record<EnrollmentCondition, string> = {
  quality_abnormal: '智商异常',
  recovery_failed: '凭据过期且自动重登失败',
  account_banned: '账号已封禁',
  workspace_unavailable: '原工作区不可访问',
}
export const conditionKeys = Object.keys(conditionLabels) as EnrollmentCondition[]

export function sameRule(a?: EnrollmentQuotaRule | null, b?: EnrollmentQuotaRule | null) {
  return a?.accountId === b?.accountId && a?.usedPercent === b?.usedPercent
    && conditionKeys.every(key => !!a?.conditions?.includes(key) === !!b?.conditions?.includes(key))
}

export function ruleSummary(rule: EnrollmentQuotaRule, reason?: EnrollmentCondition | 'weekly_quota' | null) {
  if (reason && reason !== 'weekly_quota')
    return conditionLabels[reason]
  const labels = rule.usedPercent == null ? [] : [`周额度已用 ≥ ${rule.usedPercent}%`]
  if (!reason)
    labels.push(...(rule.conditions ?? []).map(key => conditionLabels[key]))
  return labels.join(' 或 ')
}

export function canArrange(row: EnrollmentEntry) {
  return row.poolAccountIds.length === 0 && row.poolStatus === 'absent'
}

export async function previewPlanCommand(body: Record<string, unknown>) {
  if (!enrollmentPreview)
    throw new Error('本地预览未开启')
  const result = await fetch('/__preview__/enrollment', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'omit',
    redirect: 'error',
    body: JSON.stringify(body),
  })
  const data = await result.json()
  if (!result.ok)
    throw new Error(data.message || '操作失败，请刷新列表')
  return data.data?.revisions as Record<string, number> | undefined
}
