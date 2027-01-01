// Usage 列表与详情使用独立读模型；共享展示函数只依赖两者的公共字段。

import type {
  UsageAttempt,
  UsageBilling,
  UsageCost,
  UsageCostCoverage,
  UsageLatencyDetails,
  UsageListRecord,
  UsageRecordDetail,
  UsageTokenDetails,
} from '@/api'

import { t } from '@/i18n'
import { isRecord } from '@/utils/object'
import { formatDuration, formatPercent } from './format'

// Usage 记录的规范化 view model：组件只消费这个形状。
export interface UsageViewModel {
  errorOrigin: UsageListRecord['errorOrigin']
  errorCode?: string | null
  errorKind?: string | null
  websocketCloseCode?: number | null
  continuationUnavailableReason?: string | null
  upstreamConnectionExitReason?: string | null
  recovered?: boolean
  retryAfterMs?: number | null
  upstreamError?: import('@/api/modules/usage').UsageUpstreamError | null
  outcome?: string
  id: string
  requestId: string
  clientApiKeyId: string | null
  clientApiKeyName?: string | null
  kind: string
  provider: string | null
  authenticationKind: string | null
  accountId: string | null
  accountEmail: string | null
  accountName: string | null
  route: string
  model: string | null
  requestedModel: string | null
  upstreamModel: string | null
  serviceTier: string | null
  statusCode: number | null
  clientTransport: string
  upstreamTransport: string | null
  attemptIndex: number | null
  attemptCount: number
  responseId: string | null
  upstreamRequestId: string | null
  protocol: string
  httpVersion: string | null
  clientStatusCode: number | null
  upstreamStatusCode: number | null
  websocketPool: { kind: string } | null
  imageGenerationRequested: boolean
  imageGenerationSucceeded: boolean | null
  latencyMs: number | null
  firstTokenLatencyMs: number | null
  latencyDetails: UsageLatencyDetails | null
  inputTokens: number | null
  outputTokens: number | null
  cachedTokens: number | null
  cacheWriteTokens: number | null
  reasoningTokens: number | null
  imageInputTokens: number | null
  imageOutputTokens: number | null
  message: string
  createdAt: string
  createdAtDisplay: string
  clientIp: string | null
  userAgent: string | null
  reasoningEffort: string | null
  effectiveReasoningEffort?: string | null
  reasoningPreset: string | null
  compact: boolean
  requestKind: string | null
  subagentKind: string | null
  tokenDetails: UsageTokenDetails
  billing: UsageBilling | null
  costs: UsageCost[]
  costCoverage: UsageCostCoverage
  firstTokenLatencyMsDisplay: string
  latencyMsDisplay: string
  logicalOutcome: string
  providerMetadata: Record<string, unknown>
  requestBody?: unknown
  responseBody?: unknown
  attempts?: UsageAttempt[]
  attemptsComplete?: boolean
}

/** 将 Usage 详情 API 记录收口为详情组件消费的形状。 */
export function normalizeUsageRecord(record: UsageRecordDetail): UsageViewModel {
  const metadata = record.metadata

  return {
    errorOrigin: record.errorOrigin,
    errorCode: record.errorCode,
    errorKind: record.errorKind,
    websocketCloseCode: record.websocketCloseCode,
    continuationUnavailableReason: record.continuationUnavailableReason,
    upstreamConnectionExitReason: record.upstreamConnectionExitReason,
    recovered: record.recovered,
    retryAfterMs: record.retryAfterMs,
    upstreamError: record.upstreamError,
    id: record.id,
    requestId: record.requestId,
    clientApiKeyId: record.clientApiKeyId,
    clientApiKeyName: record.clientApiKeyName,
    kind: record.kind,
    provider: record.provider,
    authenticationKind: record.authenticationKind,
    accountId: record.accountId,
    accountEmail: record.accountEmail,
    accountName: record.accountName,
    route: record.route,
    model: record.model,
    requestedModel: record.requestedModel,
    upstreamModel: record.upstreamModel,
    serviceTier: record.serviceTier,
    statusCode: record.statusCode,
    clientTransport: record.clientTransport,
    upstreamTransport: record.upstreamTransport,
    attemptIndex: record.attemptIndex,
    attemptCount: record.attemptCount,
    responseId: record.responseId,
    upstreamRequestId: record.upstreamRequestId,
    protocol: record.protocol,
    httpVersion: record.httpVersion,
    clientStatusCode: record.clientStatusCode,
    upstreamStatusCode: record.upstreamStatusCode,
    websocketPool: record.websocketPool,
    imageGenerationRequested: record.imageGenerationRequested,
    imageGenerationSucceeded: record.imageGenerationSucceeded,
    latencyMs: record.latencyMs,
    firstTokenLatencyMs: record.firstTokenLatencyMs,
    latencyDetails: record.latencyDetails,
    inputTokens: record.inputTokens,
    outputTokens: record.outputTokens,
    cachedTokens: record.cachedTokens,
    cacheWriteTokens: record.cacheWriteTokens,
    reasoningTokens: record.reasoningTokens,
    imageInputTokens: record.imageInputTokens,
    imageOutputTokens: record.imageOutputTokens,
    message: record.message,
    createdAt: record.createdAt,
    createdAtDisplay: record.createdAtDisplay,
    clientIp: record.clientIp,
    userAgent: record.userAgent,
    reasoningEffort: record.reasoningEffort,
    effectiveReasoningEffort: record.effectiveReasoningEffort,
    reasoningPreset: record.reasoningPreset,
    compact: record.compact === true,
    requestKind: record.requestKind,
    subagentKind: record.subagentKind,
    tokenDetails: record.tokenDetails,
    billing: record.billing,
    costs: record.costs,
    costCoverage: record.costCoverage,
    firstTokenLatencyMsDisplay: record.firstTokenLatencyMsDisplay,
    latencyMsDisplay: record.latencyMsDisplay,
    logicalOutcome: record.logicalOutcome,
    providerMetadata: metadata,
    requestBody: metadata.requestBody,
    responseBody: metadata.responseBody,
    attempts: record.attempts,
    attemptsComplete: record.attemptsComplete,
  }
}

export type UsageDisplayRecord = UsageListRecord

type UsageCommonRecord = UsageDisplayRecord | UsageViewModel

export function usageTransportType(transport?: string | null) {
  if (transport === 'local_tokenizer')
    return t('usage.error.localTokenizer')
  if (transport === 'websocket')
    return 'WS'

  if (transport === 'http_sse')
    return 'SSE'
  if (transport === 'excel_http_sse')
    return 'Excel SSE'
  if (transport === 'http' || transport === 'http_json')
    return 'HTTP'
  if (transport === 'internal')
    return 'Internal'
  return transport || '—'
}

export function usageTransportTypeClass(type: string) {
  if (type === 'WS')
    return 'bg-cp-blue-container text-cp-blue-on-container'
  if (type === 'SSE' || type === 'Excel SSE')
    return 'bg-cp-green-container text-cp-green-on-container'
  return 'bg-cp-fill-tertiary text-cp-text-secondary'
}

export type UsageAccountIdentity = Pick<UsageCommonRecord, 'accountName' | 'accountEmail' | 'accountId'>

export function usageAccountDisplay(record: UsageAccountIdentity) {
  const email = record.accountEmail?.trim()
  const primary = record.accountName?.trim() || email || record.accountId || '—'
  return {
    primary,
    secondary: email && email !== primary
      ? email
      : '',
  }
}

export function usageAccountText(record: UsageAccountIdentity) {
  const { primary, secondary } = usageAccountDisplay(record)
  return secondary
    ? `${primary} (${secondary})`
    : primary
}

export function usageAuthenticationKind(record: UsageCommonRecord) {
  return typeof record.authenticationKind === 'string' ? record.authenticationKind : null
}

export function usageClientIp(record: { clientIp?: string | null }) {
  return record.clientIp || '—'
}

export function usageUserAgent(record: { userAgent?: string | null }) {
  return record.userAgent || '—'
}

export function usageReasoningEffort(record: UsageCommonRecord) {
  const reasoningEffort = record.reasoningEffort || ''
  if (!usageIsSubagent(record) && record.reasoningPreset)
    return record.reasoningPreset
  if (record.effectiveReasoningEffort && record.effectiveReasoningEffort !== record.reasoningEffort)
    return reasoningEffort ? `${reasoningEffort} → ${record.effectiveReasoningEffort}` : record.effectiveReasoningEffort
  return reasoningEffort
}

export function usageIsSubagent(record: UsageCommonRecord) {
  return Boolean(record.subagentKind)
}

export function usageIsReview(record: UsageCommonRecord) {
  return record.subagentKind === 'review'
}

export function usageIsCompact(record: UsageCommonRecord) {
  return record.compact === true
}

export function usageModelDisplay(record: UsageCommonRecord) {
  const requestedModel = record.requestedModel || ''
  const upstreamModel = record.upstreamModel || ''
  const storedModel = record.model || ''
  const primary = requestedModel || storedModel || upstreamModel || '—'
  const secondary
    = upstreamModel && upstreamModel !== primary
      ? upstreamModel
      : requestedModel && storedModel && storedModel !== requestedModel
        ? storedModel
        : ''

  const routes = secondary
    ? [{
        model: secondary,
        kind: 'mapped' as const,
        description: `网关映射后发送给上游的模型：${secondary}`,
      }]
    : []
  return { primary, secondary, routes }
}

export function usageCacheHitRate(input?: number | null, cached?: number | null) {
  return input != null && Number.isFinite(input) && input > 0 && cached != null && cached >= 0 && cached <= input
    ? cached / input
    : null
}

export function formatUsageCacheHitRate(rate: number | null) {
  // 只有真正未命中或全部命中时才显示 0% 或 100%。
  if (rate != null && rate > 0 && rate < 0.001)
    return `<${formatPercent(0.001)}`
  if (rate != null && rate > 0.999 && rate < 1)
    return `>${formatPercent(0.999)}`
  return formatPercent(rate)
}

export function usageTokenDetails(record: UsageCommonRecord) {
  const details = record.tokenDetails
  const cacheHitRate = usageCacheHitRate(details.inputTokens, details.cachedTokens)
  const inputTokens = details.inputTokens == null
    ? null
    : Math.max(0, details.inputTokens - (details.cachedTokens ?? 0) - (details.cacheWriteTokens ?? 0))
  return {
    ...details,
    totalInputTokensDisplay: details.inputTokensDisplay,
    inputTokens,
    inputTokensDisplay: inputTokens === null ? details.inputTokensDisplay : new Intl.NumberFormat('en-US', { maximumFractionDigits: 0 }).format(inputTokens),
    cacheHitRate,
    cacheHitRateDisplay: formatUsageCacheHitRate(cacheHitRate),
  }
}

export type UsagePerformanceRecord = Pick<UsageCommonRecord, 'latencyDetails' | 'firstTokenLatencyMs' | 'latencyMs'> & {
  tokenDetails: Pick<UsageDisplayRecord['tokenDetails'], 'outputTokens'> | null
}

export function usagePerformanceDetails(record: UsagePerformanceRecord) {
  const firstTokenMs = usageFirstTokenMs(record)
  const measuredMs = durationValue(record.latencyDetails?.upstreamResponseMs)
  const upstreamMs = measuredMs !== null && measuredMs > 0 ? measuredMs : null
  const responseMs = upstreamMs ?? durationValue(record.latencyMs)
  const outputTokens = record.tokenDetails?.outputTokens
  const throughput = typeof outputTokens === 'number'
    && Number.isFinite(outputTokens)
    && outputTokens > 0
    && responseMs !== null
    && responseMs > 0
    ? outputTokens * 1000 / responseMs
    : null
  const estimated = throughput !== null && upstreamMs === null
  const throughputValue = throughput !== null && throughput < 1000
    ? new Intl.NumberFormat('en-US', { maximumSignificantDigits: 3 }).format(throughput)
    : throughput === null ? '' : formatCompactNumber(throughput)

  return {
    // 总耗时回退仅用于列表估算，不改写上游计时或性能聚合样本。
    throughputDisplay: throughput === null ? '—' : `${estimated ? '≈ ' : ''}${throughputValue} tok/s`,
    throughputDescription: estimated
      ? '按请求总耗时估算，包含等待、重试和网络时间；不代表上游生成速度。'
      : '按同一完成响应的上游耗时计算，输出 Token 包含推理。',
    firstTokenDisplay: formatDuration(firstTokenMs),
  }
}

export function usageLatencyDetails(record: UsageCommonRecord) {
  const latencyDetails = record.latencyDetails
  const firstTokenMs = usageFirstTokenMs(record)
  const firstEventMs = durationValue(latencyDetails?.firstEventMs)
  const totalMs = durationValue(record.latencyMs)
  const firstReasoningMs = durationValue(latencyDetails?.firstReasoningMs)
  const firstTextMs = durationValue(latencyDetails?.firstTextMs)
  const breakdownItems = []

  if (firstTokenMs !== null && totalMs !== null && firstTokenMs <= totalMs) {
    breakdownItems.push({ label: '首响应等待', value: formatDuration(firstTokenMs) })

    if (firstTextMs !== null && firstTextMs >= firstTokenMs && firstTextMs <= totalMs) {
      const beforeTextMs = firstTextMs - firstTokenMs
      if (beforeTextMs > 0) {
        breakdownItems.push({
          label: firstReasoningMs === firstTokenMs ? '推理到正文' : '首响应到正文',
          value: formatDuration(beforeTextMs),
        })
      }
      breakdownItems.push({ label: '正文生成', value: formatDuration(totalMs - firstTextMs) })
    }
    else {
      breakdownItems.push({
        label: '首响应后完成',
        value: formatDuration(totalMs - firstTokenMs),
      })
    }
  }

  const transportItems = [
    { label: '准入判定', value: durationValue(latencyDetails?.admissionDecisionMs) },
    { label: '账号选择等待', value: durationValue(latencyDetails?.accountSelectionWaitMs) },
    {
      label: '传输决策等待',
      value: durationValue(latencyDetails?.transportDecisionWaitMs),
    },
    { label: 'WebSocket 连接', value: durationValue(latencyDetails?.wsConnectMs) },
    { label: '上游响应头', value: durationValue(latencyDetails?.upstreamHeadersMs) },
    { label: '首个上游事件', value: firstEventMs },
    { label: '上游处理', value: durationValue(latencyDetails?.openaiProcessingMs) },
    { label: 'API 开销', value: durationValue(latencyDetails?.upstreamApiOverheadMs) },
    { label: '引擎耗时', value: durationValue(latencyDetails?.upstreamEngineMs) },
    { label: '模型首字', value: durationValue(latencyDetails?.upstreamModelTtftMs) },
    { label: '模型生成', value: durationValue(latencyDetails?.upstreamModelGenerationMs) },
    { label: '首个可见输出前的推理', value: durationValue(latencyDetails?.upstreamPreVisibleInferenceMs) },
  ]
    .filter(item => item.value !== null)
    .map(({ label, value }) => ({
      label,
      value: value !== null && value < 1000 && !Number.isInteger(value)
        ? `${Number(value.toFixed(3))} ms`
        : formatDuration(value),
    }))

  if (
    latencyDetails?.capacityUsedSlots != null
    && latencyDetails.capacityTotalSlots != null
  ) {
    transportItems.push({
      label: '账号槽位快照',
      value: `${latencyDetails.capacityUsedSlots} / ${latencyDetails.capacityTotalSlots}`,
    })
  }

  return {
    // 首响应包含协议数据，正文与推理仍使用各自独立的计时。
    firstOutputLabel: firstTokenMs === null && firstEventMs !== null ? '首事件' : '首响应',
    firstOutputDisplay: formatDuration(firstTokenMs ?? firstEventMs),
    firstOutputSeverity: latencySeverity(firstTokenMs ?? firstEventMs, [10_000, 30_000, 60_000]),
    totalDisplay: formatDuration(totalMs),
    totalSeverity: latencySeverity(totalMs, [60_000, 180_000, 300_000]),
    breakdownItems,
    transportItems,
  }
}

function latencySeverity(ms: number | null, thresholds: readonly [number, number, number]): 'good' | 'warn' | 'slow' | 'critical' | null {
  if (ms === null)
    return null
  if (ms >= thresholds[2])
    return 'critical'
  if (ms >= thresholds[1])
    return 'slow'
  if (ms >= thresholds[0])
    return 'warn'
  return 'good'
}

export function usageBilling(record: UsageCommonRecord) {
  return record.billing
}

export function usageBillingText(record: UsageCommonRecord) {
  const amount = usageBilling(record)?.totalAmountDisplay
  if (amount)
    return amount
  return record.costCoverage?.notBillable === 1 ? t('usage.billing.notBillable') : '—'
}

export function visibleRequestText(record: UsageViewModel) {
  const body = record.requestBody
  if (!body)
    return ''

  return extractInputText(body) || JSON.stringify(body, null, 2)
}

export function visibleResponseText(record: UsageViewModel) {
  const body = record.responseBody
  if (!body)
    return ''

  if (typeof body === 'string')
    return body

  return stringProperty(asRecord(body), 'output_text') || extractOutputText(body) || JSON.stringify(body, null, 2)
}

function durationValue(value: unknown) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

function formatCompactNumber(value: number) {
  return new Intl.NumberFormat('en-US', {
    maximumFractionDigits: value >= 100 ? 0 : 1,
  }).format(value)
}

function usageFirstTokenMs(record: Pick<UsageCommonRecord, 'firstTokenLatencyMs' | 'latencyDetails'>) {
  return durationValue(record.firstTokenLatencyMs ?? record.latencyDetails?.firstTokenMs)
}

function extractInputText(body: unknown) {
  const input = property(asRecord(body), 'input')
  if (typeof input === 'string')
    return input

  if (!Array.isArray(input))
    return ''

  return input
    .flatMap((item) => {
      const content = property(asRecord(item), 'content')
      if (typeof content === 'string')
        return [content]

      if (!Array.isArray(content))
        return []

      return content.flatMap((part) => {
        const value = asRecord(part)
        const text = stringProperty(value, 'text')
        return value?.type === 'input_text' && text ? [text] : []
      })
    })
    .filter(Boolean)
    .join('\n')
}

function extractOutputText(body: unknown) {
  const output = property(asRecord(body), 'output')
  if (!Array.isArray(output))
    return ''

  return output
    .flatMap((item) => {
      const content = property(asRecord(item), 'content')
      if (!Array.isArray(content))
        return []
      return content.flatMap((part) => {
        const text = stringProperty(asRecord(part), 'text')
        return text ? [text] : []
      })
    })
    .filter(Boolean)
    .join('\n')
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return isRecord(value) ? value : undefined
}

function property(value: Record<string, unknown> | undefined, key: string) {
  return value?.[key]
}

function stringProperty(value: Record<string, unknown> | undefined, key: string) {
  const valueAtKey = property(value, key)
  return typeof valueAtKey === 'string' ? valueAtKey : undefined
}
