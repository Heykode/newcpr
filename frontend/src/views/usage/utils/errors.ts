import type { UsageListRecord } from '@/api'
import { t } from '@/i18n'

function codexErrorReason(code: string | null | undefined): string | undefined {
  switch (code) {
    case 'previous_response_not_found': return t('usage.error.continuationUnavailable')
    case 'websocket_connection_limit_reached': return t('usage.error.connectionLimit')
    case 'context_length_exceeded': return t('usage.error.contextTooLong')
    case 'insufficient_quota': return t('accounts.fields.quotaExhausted')
    case 'server_is_overloaded': return t('usage.error.upstreamCapacityUnavailable')
  }
}

function gatewayErrorMessage(kind: string | null | undefined, message: string | null | undefined) {
  if (kind === 'process_interrupted') {
    if (message === 'request did not reach a terminal state')
      return t('usage.error.processInterrupted')
    if (message === 'request recovery lease is missing')
      return t('usage.error.requestTrackingLost')
  }
  return message
}

export function usageErrorMessage(
  record: { errorKind?: string | null, logicalOutcome?: string, outcome?: string },
  message: string | null | undefined,
  upstreamMessage: string | null | undefined,
) {
  if (upstreamMessage)
    return upstreamMessage
  const saved = message?.trim()
  return saved && saved !== (record.logicalOutcome ?? record.outcome)
    ? gatewayErrorMessage(record.errorKind, saved.replace(/^OpenAI upstream failure: /, ''))
    : t('usage.error.noDetails')
}

// 只解释已记录的事实，不根据错误文案推测关闭原因。
export function upstreamCyberPolicy(record: Partial<Pick<UsageListRecord, 'errorCode' | 'errorOrigin'>>) {
  return record.errorOrigin === 'upstream' && record.errorCode?.trim().toLowerCase() === 'cyber_policy'
}

export function usageErrorSummary(record: Partial<Pick<UsageListRecord, 'errorMessage' | 'errorOrigin' | 'provider' | 'errorCode' | 'errorKind' | 'websocketCloseCode' | 'continuationUnavailableReason' | 'upstreamConnectionExitReason'>>): string | null {
  if (upstreamCyberPolicy(record))
    return t('usage.error.cyberPolicy')
  const codexReason = record.provider === 'openai' ? codexErrorReason(record.errorCode) : undefined
  if (!codexReason) {
    const reason = usageErrorReason(record.errorKind) || usageErrorReason(record.errorCode)
    if (reason)
      return reason
    if (record.errorKind === 'rate_limited' || record.errorCode === 'rate_limited')
      return t('usage.error.requestLimited')
  }
  if (record.errorKind === 'process_interrupted')
    return record.errorMessage === 'request recovery lease is missing' ? t('usage.error.requestTrackingLost') : t('usage.error.processInterrupted')
  if (record.errorKind === 'continuation_recovery_required') {
    return record.continuationUnavailableReason === 'reused_connection_lost' && record.upstreamConnectionExitReason === 'max_age_expired'
      ? t('usage.error.continuationExpired')
      : t('usage.error.continuationUnavailable')
  }
  if (record.websocketCloseCode != null) {
    const reasons: Record<number, string> = { 1012: t('usage.error.upstreamRestarted'), 1013: t('usage.error.upstreamBusy'), 1009: t('common.errors.payloadTooLarge') }
    return reasons[record.websocketCloseCode] ?? codexReason ?? t('usage.error.upstreamConnectionClosed')
  }
  if (codexReason)
    return codexReason
  if (record.upstreamConnectionExitReason === 'upstream_close' || record.upstreamConnectionExitReason === 'normal_close')
    return t('usage.error.upstreamConnectionClosed')
  return gatewayErrorMessage(record.errorKind, record.errorMessage) || record.errorCode || record.errorKind || null
}

export function usageDisplayOutcome(outcome: string, errorCode: string | null | undefined, errorKind: string | null | undefined): string {
  // 已开始交付的请求仍可能明确失败，展示不改变原始终态
  // 进程中断和缺少明确错误的断流保留未完成，不从 HTTP 状态或文案推断
  if (outcome === 'incomplete' && errorKind !== 'process_interrupted' && (errorCode || errorKind === 'timeout'))
    return 'failed'
  return outcome
}

export function usageErrorTitle(record: { logicalOutcome: string, errorCode?: string | null, errorKind?: string | null }): string {
  return usageDisplayOutcome(record.logicalOutcome, record.errorCode, record.errorKind) === 'incomplete'
    ? t('usage.error.responseIsNotComplete')
    : t('usage.error.requestFailed')
}

export function usageErrorOrigin(record: { errorOrigin?: UsageListRecord['errorOrigin'] }) {
  const origins = {
    proxy: {
      label: t('usage.error.origin.proxy'),
      className: 'text-cp-blue-text',
      hint: null,
    },
    upstream: {
      label: t('usage.error.origin.upstream'),
      className: 'text-cp-error-text',
      hint: null,
    },
    connection: {
      label: t('usage.error.origin.connection'),
      className: 'text-cp-warning-text',
      hint: t('usage.error.origin.connectionHint'),
    },
    unknown: {
      label: t('usage.error.origin.unknown'),
      className: 'text-cp-text-secondary',
      hint: t('usage.error.origin.unknownHint'),
    },
  }
  return { kind: record.errorOrigin, ...origins[record.errorOrigin ?? 'unknown'] }
}

export function usageSendStateText(state: string) {
  switch (state) {
    case 'not_sent': return t('usage.error.sendState.notSent')
    case 'sent': return t('usage.error.sendState.sent')
    case 'ambiguous': return t('usage.error.sendState.ambiguous')
    case 'unknown': return t('usage.error.responseNotRecorded')
    default: return state
  }
}

export function usageErrorReason(code: string | null | undefined): string | undefined {
  switch (code) {
    case 'no_available_provider': return t('usage.error.noAvailableProvider')
    case 'account_pool_quota_exhausted':
    case 'quota_exhausted': return t('accounts.fields.quotaExhausted')
    case 'upstream_capacity_unavailable': return t('usage.error.upstreamCapacityUnavailable')
    case 'rate_limit_exceeded': return t('common.errors.rateLimited')
    case 'invalid_request': return t('common.errors.invalidParameters')
    case 'upstream_connection_closed': return t('usage.error.upstreamConnectionClosed')
    case 'upstream_timeout': return t('common.errors.upstreamTimeout')
    case 'timeout':
    case 'request_timeout': return t('common.errors.timeout')
    case 'concurrency_queue_timeout': return t('usage.error.queueTimeout')
    case 'concurrency_queue_full': return t('usage.error.queueFull')
    case 'message_too_big': return t('common.errors.payloadTooLarge')
    case 'cancelled':
    case 'request_cancelled': return t('common.errors.canceled')
    case 'internal_error': return t('common.errors.internal')
  }
}
