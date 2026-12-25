import type { Component } from 'vue'
import type { Account, AccountErrorReason, AccountStatus } from '@/api'
import { AlertTriangle, CircleCheck, Gauge, Power, Timer } from '@lucide/vue'
import { t } from '@/i18n'
import { formatDateTime, parseTimestamp } from '@/utils/date'

import { errorReasonLabels, groupedAccountQuotaWindows, quotaWindowLabel, statusLabels, statusTones } from '../../constants'

export type AccountStatusDisplayMode = AccountStatus | 'refresh_backoff'

type AccountStatusTone = (typeof statusTones)[AccountStatus]

interface AccountStatusDisplayDefinition {
  tone: AccountStatusTone
  label: string
  title?: string
  description: string
  recoveryHint: string
  icon: Component
}

interface AccountStatusStyle {
  text: string
  badge: string
  icon: string
}

export interface AccountStatusPresentation {
  protectionDetail: { title: string, description: string, time: string | null, hint: string } | null
  mode: AccountStatus
  statusStyle: AccountStatusStyle
  label: string
  title: string
  description: string
  recoveryHint: string
  icon: Component
  hasDetail: boolean
  errorText: string | null
  nextRefreshDisplay: string | null
  rateLimitRecovery: string | null
  limitedGroups: { key: string, label: string, untilDisplay: string }[]
  modelRateLimits: { model: string, reason: string, timing: string, untilDisplay: string }[]
  triggerLabel: string
}

export interface AccountStatusPresentationInput {
  quota?: Account['quota']
  errorProtection?: Account['errorProtection']
  status: AccountStatus
  errorReason: AccountErrorReason | null
  errorMessage: string | null
  rateLimitedUntil: string | null
  nextRefreshAt: string | null
  now: number
}

const statusStyles: Record<AccountStatusTone, AccountStatusStyle> = {
  success: {
    text: 'text-cp-success-text',
    badge: 'bg-cp-success-container text-cp-success-on-container',
    icon: 'bg-cp-success-container text-cp-success-on-container',
  },
  danger: {
    text: 'text-cp-error-text',
    badge: 'bg-cp-error-container text-cp-error-on-container',
    icon: 'bg-cp-error-container text-cp-error-on-container',
  },
  warning: {
    text: 'text-cp-warning-text',
    badge: 'bg-cp-warning-container text-cp-warning-on-container',
    icon: 'bg-cp-warning-container text-cp-warning-on-container',
  },
  info: {
    text: 'text-cp-info-text',
    badge: 'bg-cp-info-container text-cp-info-on-container',
    icon: 'bg-cp-info-container text-cp-info-on-container',
  },
  normal: {
    text: 'text-cp-text-secondary',
    badge: 'bg-cp-fill-quaternary text-cp-text-secondary',
    icon: 'bg-cp-fill-quaternary text-cp-text-secondary',
  },
}

const displayDefinitions: Record<AccountStatusDisplayMode, AccountStatusDisplayDefinition> = {
  quota_paused: {
    tone: statusTones.quota_paused,
    label: statusLabels.quota_paused,
    description: '已达到通用额度窗口的使用上限，暂不参与调度。',
    recoveryHint: '额度重置并刷新确认后自动恢复，也可调整或移除额度上限。',
    icon: Gauge,
  },
  refresh_backoff: {
    tone: 'warning',
    label: '退避中',
    title: 'OAuth 刷新退避',
    description: '刷新失败，系统正在等待下一次自动尝试。',
    recoveryHint: '系统会在计划时间自动重试。',
    icon: Timer,
  },
  normal: {
    tone: statusTones.normal,
    label: statusLabels.normal,
    description: '该账号当前状态需要关注。',
    recoveryHint: '重新测试连接以获取最新状态。',
    icon: CircleCheck,
  },
  quota_exhausted: {
    tone: statusTones.quota_exhausted,
    label: statusLabels.quota_exhausted,
    description: '该账号当前状态需要关注。',
    recoveryHint: '重新测试连接以获取最新状态。',
    icon: Gauge,
  },
  rate_limited: {
    tone: statusTones.rate_limited,
    label: statusLabels.rate_limited,
    description: '上游暂时限制了请求频率，系统正在冷却该账号。',
    recoveryHint: '冷却结束后，系统会自动恢复调度。',
    icon: Timer,
  },
  disabled: {
    tone: statusTones.disabled,
    label: statusLabels.disabled,
    description: '该账号已暂停调度。',
    recoveryHint: '重新启用后按账号实际状态参与调度。',
    icon: Power,
  },
  error: {
    tone: statusTones.error,
    label: statusLabels.error,
    description: '该账号暂不参与调度，处理凭据后可重新测试连接。',
    recoveryHint: '重新测试连接以获取最新状态。',
    icon: AlertTriangle,
  },
}

const errorRecoveryHints: Record<AccountErrorReason, string> = {
  account_unverified: '重新授权后，账号会重新参与调度。',
  access_token_expired: '重新授权后，账号会重新参与调度。',
  credential_expired: '重新授权后，账号会重新参与调度。',
  credential_invalid: '请更新或重新导入凭据，再次测试连接。',
  account_banned: '请确认上游账号状态，解除限制后再启用。',
}

export function resolveAccountStatusPresentation(
  input: AccountStatusPresentationInput,
): AccountStatusPresentation {
  const limitedGroups = groupedAccountQuotaWindows((input.quota?.windows ?? []).filter(window =>
    window.groupDeniedUntil && Date.parse(window.groupDeniedUntil) > input.now,
  )).map(({ key, label, windows }) => ({
    key,
    label: label ?? quotaWindowLabel(windows[0]!),
    untilDisplay: windows[0]!.groupDeniedUntilDisplay ?? '—',
  }))
  const modelRateLimits = (input.quota?.modelRateLimits ?? []).map((limit) => {
    const seconds = Math.max(0, Math.ceil((Date.parse(limit.until) - input.now) / 1000))
    return {
      model: limit.model,
      reason: t('accounts.status.modelRateLimited'),
      timing: seconds > 0
        ? t('accounts.status.modelCooldownRemaining', { seconds })
        : t('accounts.status.modelCooldownEnded'),
      untilDisplay: seconds > 0
        ? limit.untilDisplay
        : '',
    }
  })
  const protection = input.errorProtection
  const protectionDetail = protection
    ? {
        title: protection.requiresProbe && Date.parse(protection.until) <= input.now ? '等待恢复探测' : '错误保护',
        description: protection.rules.map(rule => rule.name).join('、') || '匹配错误规则，暂时停止调度',
        time: protection.requiresProbe && Date.parse(protection.until) <= input.now ? '等待探测' : remainingTime(protection.until, input.now),
        hint: protection.requiresProbe ? '冷却到期后探测成功才解除保护；其他暂停与额度状态独立保留。' : '冷却到期解除保护；其他暂停与额度状态独立保留。',
      }
    : null
  const nextRefreshTimestamp = input.nextRefreshAt === null
    ? null
    : parseTimestamp(input.nextRefreshAt)
  const isBackoff = input.status !== 'disabled'
    && nextRefreshTimestamp !== null
    && nextRefreshTimestamp > input.now
  const mode = input.status
  let definition = mode === 'normal' && isBackoff ? displayDefinitions.refresh_backoff : displayDefinitions[mode]
  if (mode === 'quota_exhausted' && limitedGroups.length) {
    definition = {
      ...definition,
      description: t('accounts.status.allGroupsExhausted'),
      recoveryHint: t('accounts.status.groupLimitRecovery'),
    }
  }
  else if (mode === 'rate_limited' && !input.rateLimitedUntil && !protection) {
    if (limitedGroups.length) {
      definition = {
        ...definition,
        title: t('accounts.status.groupQuotaLimited'),
        description: t('accounts.status.groupLimitScope'),
        recoveryHint: t('accounts.status.groupLimitRecovery'),
        icon: Gauge,
      }
    }
    else if (modelRateLimits.length) {
      definition = { ...definition, description: t('accounts.status.modelLimitScope') }
    }
  }
  const paused = mode === 'quota_paused' ? input.quota?.pausedWindows.map(key => input.quota?.windows.find(window => window.key === key)).filter(window => window !== undefined) ?? [] : []
  const description = paused.length ? `已达到 ${paused.map(window => quotaWindowLabel(window)).join(' / ')} 使用上限。` : definition.description
  const nextRefreshDisplay = isBackoff ? formatDateTime(nextRefreshTimestamp) : null
  const reasonLabel = input.errorReason ? errorReasonLabels[input.errorReason] : null
  const label = statusLabels[mode]
  const title = mode === 'error' ? reasonLabel ?? label : definition.title ?? label
  const rateLimitRecovery = input.status === 'rate_limited'
    ? remainingTime(input.rateLimitedUntil, input.now)
    : null
  const recoveryHint = mode === 'error' && input.errorReason
    ? isBackoff && input.errorReason === 'access_token_expired' ? displayDefinitions.refresh_backoff.recoveryHint : errorRecoveryHints[input.errorReason]
    : definition.recoveryHint
  const hasDetail = !!protectionDetail || mode === 'rate_limited' || modelRateLimits.length > 0 || mode === 'quota_paused' || input.status === 'error' || (mode === 'quota_exhausted' && limitedGroups.length > 0) || isBackoff
  const retry = nextRefreshDisplay ? ` 下次尝试：${nextRefreshDisplay}。` : ''
  const triggerLabel = `${title === label ? label : `${label} · ${title}`}。${protectionDetail?.title ?? ''}${[description, ...limitedGroups.map(group => group.label), ...modelRateLimits.map(limit => limit.model)].filter(Boolean).join(' · ')}${retry} 点击或聚焦查看详情。`

  return {
    mode,
    protectionDetail,
    statusStyle: statusStyles[statusTones[mode]],
    label,
    title,
    description,
    recoveryHint,
    icon: definition.icon,
    hasDetail,
    errorText: input.errorMessage || null,
    nextRefreshDisplay,
    rateLimitRecovery: mode === 'quota_paused' ? paused.map(window => `${quotaWindowLabel(window)}：${window.resetAtDisplay}`).join(' / ') || null : rateLimitRecovery,
    triggerLabel,
    limitedGroups,
    modelRateLimits,
  }
}

function remainingTime(value: string | null, now: number) {
  if (!value)
    return null

  const until = parseTimestamp(value)
  if (until === null)
    return value

  const minutes = Math.round((until - now) / 60_000)
  if (minutes < 1)
    return value
  if (minutes < 60)
    return `剩余 ${minutes} 分钟`

  const hours = Math.floor(minutes / 60)
  const remainingMinutes = minutes % 60
  return remainingMinutes === 0
    ? `剩余 ${hours} 小时`
    : `剩余 ${hours} 小时 ${remainingMinutes} 分`
}
