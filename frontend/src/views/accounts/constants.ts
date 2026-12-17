import type { AccountErrorReason, AccountStatus, getAccounts } from '@/api'
import { defineTableColumns } from '@/components/base/BaseTable/columns'
import { t } from '@/i18n'
import { formatInteger } from '@/utils/number'

export type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]
export type AccountQuotaWindow = AccountRow['quota']['windows'][number]

// Provider-scoped filters group aliases exactly as the account plan column does.
export const codexPlanFilterOptions = [
  { label: '全部套餐', value: '' },
  { label: 'Free', value: 'openai:free' },
  { label: 'Go', value: 'openai:go' },
  { label: 'Plus', value: 'openai:plus' },
  { label: 'ProLite', value: 'openai:prolite' },
  { label: 'Pro', value: 'openai:pro' },
  { label: 'ProMax', value: 'openai:promax' },
  { label: 'Business', value: 'openai:team' },
  { label: 'Business Premium', value: 'openai:self_serve_business_prolite' },
  { label: 'Enterprise', value: 'openai:enterprise' },
  { label: 'Enterprise (Automation)', value: 'openai:enterprise_cbp_automation' },
  { label: 'Edu', value: 'openai:edu' },
  { label: 'Edu Plus', value: 'openai:edu_plus' },
  { label: 'Edu Pro', value: 'openai:edu_pro' },
  { label: 'Academic Researchers', value: 'openai:sci' },
  { label: 'Academic Researchers Plus', value: 'openai:sci_plus' },
]

export interface AccountQuotaWindowEntry {
  key: string
  label: string | null
  windows: AccountQuotaWindow[]
}

const quotaGroupOrder = new Map([
  ['shortTerm', 0],
  ['monthly', 1],
  ['other', 2],
])

export const accountColumns = defineTableColumns<AccountRow>([
  { key: 'expander', kind: 'expander' },
  { key: 'selection', kind: 'selection' },
  {
    key: 'identity',
    label: '账号',
    kind: 'identity',
    size: '3xl',
    grow: 1,
    sortable: 'name',
  },
  { key: 'status', label: '状态', kind: 'status', align: 'center', sortable: true },
  { key: 'planType', label: '套餐', kind: 'status', align: 'center', sortable: true },
  { key: 'capacity', label: '容量', kind: 'numeric', align: 'center' },
  { key: 'health', label: '健康', kind: 'custom', size: 'lg' },
  { key: 'usage', label: '用量', kind: 'custom', size: '2xl', sortable: true, grow: 1 },
  { key: 'resetCredits', label: '可用重置', kind: 'custom', size: 'md', align: 'center' },
  { key: 'groups', label: '账号分组', kind: 'status', size: 'xl', sortable: true },
  { key: 'outboundProxy', label: t('accounts.fields.proxy'), kind: 'custom', size: 'sm', align: 'center' },
  {
    key: 'lastUsedAt',
    label: '最后使用',
    kind: 'datetime',
    size: 'md',
    sortable: true,
    emptyText: '',
  },
  {
    key: 'weight',
    label: '优先级',
    kind: 'numeric',
    size: 'sm',
    align: 'center',
  },
  { key: 'purchaseCost', label: '保本价', kind: 'custom', size: 'md', align: 'center' },
  {
    key: 'reloginCount',
    label: '重登次数',
    kind: 'numeric',
    size: 'md',
    align: 'center',
    sortable: true,
  },
  {
    key: 'addedAt',
    label: '创建时间',
    kind: 'datetime',
    sortable: true,
    format: (_value, row) => row.addedAtDisplay,
  },
  {
    key: 'accessTokenExpiresAtDisplay',
    label: '令牌过期',
    kind: 'datetime',
    minWidth: 160,
    sortable: 'expiresAt',
    format: value => optionalAccountCell(value),
    emptyText: '',
  },
  { key: 'actions', label: '操作', kind: 'actions', actionCount: 3 },
])

export const accountColumnOptions = accountColumns
  .filter(column => !['expander', 'selection', 'actions'].includes(column.key))
  .map(column => ({ key: column.key, label: column.label ?? column.key }))

const allowedKeys: string[] = accountColumnOptions.map(column => column.key)
export const defaultAccountColumnKeys = allowedKeys.filter(key => key !== 'outboundProxy')

export function readAccountColumnKeys(raw: string): string[] {
  const defaults = [...defaultAccountColumnKeys]
  try {
    const stored: unknown = JSON.parse(raw)
    const legacy = Array.isArray(stored)
    const version = stored && typeof stored === 'object' && 'version' in stored ? stored.version : null
    const keys: unknown = legacy
      ? stored
      : stored && typeof stored === 'object' && (version === 2 || version === 3 || version === 4 || version === 5) && 'keys' in stored
        ? stored.keys
        : null
    if (!Array.isArray(keys))
      return defaults
    const selected = [...new Set(keys
      .map(key => key === 'addedAtDisplay' ? 'addedAt' : key)
      .filter((key): key is string => typeof key === 'string' && allowedKeys.includes(key)))]
    if ((legacy || version === 2) && !selected.includes('weight'))
      selected.push('weight')
    if (legacy && !selected.includes('reloginCount'))
      selected.push('reloginCount')
    if (version !== 4 && version !== 5 && !selected.includes('purchaseCost'))
      selected.push('purchaseCost')
    if (version !== 5 && !selected.includes('resetCredits'))
      selected.push('resetCredits')
    return selected
  }
  catch {
    return defaults
  }
}

export function writeAccountColumnKeys(keys: string[]): string {
  return JSON.stringify({ version: 5, keys })
}

export const statusLabels: Record<AccountStatus, string> = {
  normal: '正常',
  quota_paused: '额度暂停',
  quota_exhausted: '配额耗尽',
  rate_limited: '限流中',
  disabled: '暂停',
  error: '错误',
}

export const statusTones: Record<AccountStatus, 'success' | 'danger' | 'warning' | 'info' | 'normal'> = {
  normal: 'success',
  quota_paused: 'warning',
  quota_exhausted: 'warning',
  rate_limited: 'warning',
  disabled: 'normal',
  error: 'danger',
}

export const accountStatusFilterOptions = [
  { label: '全部状态', value: '' },
  { label: statusLabels.normal, value: 'normal' },
  { label: statusLabels.quota_paused, value: 'quota_paused' },
  { label: statusLabels.quota_exhausted, value: 'quota_exhausted' },
  { label: statusLabels.rate_limited, value: 'rate_limited' },
  { label: statusLabels.disabled, value: 'disabled' },
  { label: statusLabels.error, value: 'error' },
]

/** `error` 分类下具体原因的展示文案（对应后端 `errorReason`）。 */
export const errorReasonLabels: Record<AccountErrorReason, string> = {
  account_unverified: '账号身份尚未确认',
  access_token_expired: 'Access Token 已过期',
  credential_expired: '凭据已过期',
  credential_invalid: '凭据无效',
  account_banned: '账号不可用或已被封禁',
}

/**
 * 后端统一派生状态，关闭开关优先返回 disabled；前端不再独立派生。
 */
export function derivedAccountStatus(row: AccountRow): AccountStatus {
  return row.status
}

export function visibleSummaryQuotaWindows(windows: AccountQuotaWindow[]) {
  const known = windows.filter(window => window.group !== 'other')
  return known.length > 0 ? known.sort(compareQuotaWindows) : orderedPanelQuotaWindows(windows)
}

export function panelQuotaWindows(windows: AccountQuotaWindow[]) {
  const accountWindows = windows.filter(window => window.accountWide)
  return accountWindows.some(window => typeof window.usedPercent === 'number') ? accountWindows : windows
}

export function orderedPanelQuotaWindows(windows: AccountQuotaWindow[]) {
  return [...windows].sort(compareQuotaWindows)
}

export function groupedAccountQuotaWindows(windows: AccountQuotaWindow[]) {
  const entries: AccountQuotaWindowEntry[] = []
  const limitEntryIndexes = new Map<string, number>()

  for (const window of windows) {
    const limitLabel = quotaLimitLabel(window)
    if (!window.limitId || !limitLabel) {
      entries.push({ key: window.key, label: null, windows: [window] })
      continue
    }

    const existingIndex = limitEntryIndexes.get(window.limitId)
    if (existingIndex !== undefined) {
      entries[existingIndex]?.windows.push(window)
      continue
    }

    limitEntryIndexes.set(window.limitId, entries.length)
    entries.push({
      key: `limit:${window.limitId}`,
      label: limitLabel,
      windows: [window],
    })
  }

  for (const entry of entries)
    entry.windows.sort(compareQuotaLimitWindows)

  return entries
}

export function modelSuccessRateTextClass(successRate: number | null) {
  if (successRate === null)
    return 'text-cp-text-quaternary'
  if (successRate >= 99.5)
    return 'text-cp-success-text'
  if (successRate >= 98)
    return 'text-cp-cyan-text'
  if (successRate >= 95)
    return 'text-cp-warning-text'
  return 'text-cp-error-text'
}

function compareQuotaWindows(left: AccountQuotaWindow, right: AccountQuotaWindow) {
  const groupDifference = groupOrder(left) - groupOrder(right)
  if (groupDifference !== 0)
    return groupDifference

  // 同组保留 Provider 的投影顺序，避免按窗口时长打散 core 与模型专属额度。
  return 0
}

function groupOrder(window: AccountQuotaWindow) {
  return quotaGroupOrder.get(window.group) ?? quotaGroupOrder.size
}

function compareQuotaLimitWindows(left: AccountQuotaWindow, right: AccountQuotaWindow) {
  const durationDifference = windowDurationOrder(left.windowSeconds)
    - windowDurationOrder(right.windowSeconds)
  if (durationDifference !== 0)
    return durationDifference

  return windowRoleOrder(left.role) - windowRoleOrder(right.role)
}

function windowDurationOrder(windowSeconds: number | null) {
  return windowSeconds ?? Number.POSITIVE_INFINITY
}

function windowRoleOrder(role: AccountQuotaWindow['role']) {
  switch (role) {
    case 'primary':
      return 0
    case 'secondary':
      return 1
    case 'monthly':
      return 2
    default:
      return 3
  }
}

const quotaLimitLabels = new Map([
  [
    'gemini models',
    () => t('accounts.quota.groups.geminiModels'),
  ],
  [
    'claude and gpt models',
    () => t('accounts.quota.groups.claudeGptModels'),
  ],
])

export function quotaLimitLabel(window: AccountQuotaWindow) {
  if (window.limitId === 'codex')
    return t('accounts.quota.general')

  const name = window.limitName?.trim().toLowerCase().replace(/\s+/g, ' ')
  const label = quotaLimitLabels.get(name ?? '')
  return label?.() ?? window.limitName
}

const quotaWindowPeriods = [
  {
    seconds: 18_000,
    label: () => t('accounts.quota.windows.fiveHour'),
  },
  {
    seconds: 86_400,
    label: () => t('accounts.quota.windows.daily'),
  },
  {
    seconds: 604_800,
    label: () => t('accounts.quota.windows.weekly'),
  },
  {
    seconds: 2_592_000,
    label: () => t('accounts.quota.windows.monthly'),
  },
  {
    seconds: 31_536_000,
    label: () => t('accounts.quota.windows.annual'),
  },
]

export function quotaWindowLabel(window: AccountQuotaWindow, includeLimitName = true) {
  const seconds = window.windowSeconds
  // 沿用 Codex 官方的显示时长容差；仅决定文案，不改变后端窗口归属或额度判定。
  const period = seconds === null
    ? undefined
    : quotaWindowPeriods.find(period =>
        seconds >= period.seconds * 0.95 && seconds <= period.seconds * 1.05,
      )
  let label: string
  if (period) {
    label = period.label()
  }
  else if (seconds !== null && seconds > 0) {
    if (seconds % 86_400 === 0) {
      label = t('accounts.quota.windows.days', {
        duration: formatInteger(seconds / 86_400),
      })
    }
    else if (seconds % 3_600 === 0) {
      label = t('accounts.quota.windows.hours', {
        duration: formatInteger(seconds / 3_600),
      })
    }
    else {
      label = t('accounts.quota.windows.minutes', {
        duration: formatInteger(Math.ceil(seconds / 60)),
      })
    }
  }
  else if (window.role === 'monthly') {
    label = t('accounts.quota.windows.monthly')
  }
  else if (window.role === 'primary') {
    label = t('accounts.quota.windows.primary')
  }
  else if (window.role === 'secondary') {
    label = t('accounts.quota.windows.secondary')
  }
  else {
    label = window.windowLabelDisplay
  }

  return includeLimitName && window.limitName && window.limitId !== 'codex'
    ? `${quotaLimitLabel(window)} · ${label}`
    : label
}

function optionalAccountCell(value: unknown) {
  return value === '—' || value === '-' ? '' : value
}
