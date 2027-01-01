import type { RequestOptions } from '../request'
import type { AnalyticsMetadata } from './analytics'
import { OBSERVABILITY_TIMEOUT_MS } from '../constants'
import request from '../request'

export interface UsageTokenDetails {
  inputTokens: number | null
  outputTokens: number | null
  cachedTokens: number | null
  cacheWriteTokens: number | null
  reasoningTokens: number | null
  imageInputTokens: number | null
  imageOutputTokens: number | null
  totalTokens: number | null
  inputTokensDisplay: string
  outputTokensDisplay: string
  cachedTokensDisplay: string
  cacheWriteTokensDisplay: string
  reasoningTokensDisplay: string
  imageInputTokensDisplay: string
  imageOutputTokensDisplay: string
  totalTokensDisplay: string
}

export interface UsageCost {
  currency: string
  estimatedAmount: string
}

export interface UsageCostCoverage {
  known: number
  partial: number
  unknown: number
  notBillable: number
}

export interface UsageBilling {
  image?: {
    inputAmountDisplay: string
    cacheReadAmountDisplay: string
    inputPriceDisplay: string
    cacheReadPriceDisplay: string
  }
  longContextBillingApplied?: boolean
  inputAmountDisplay: string
  outputAmountDisplay: string
  cacheReadAmountDisplay: string
  cacheWriteAmountDisplay: string
  standardAmountDisplay: string
  totalAmountDisplay: string
  inputPriceDisplay: string
  outputPriceDisplay: string
  cacheReadPriceDisplay: string
  cacheWritePriceDisplay: string
  serviceTierDisplay: string
  multiplierDisplay: string
}

export interface UsageLatencyDetails {
  upstreamResponseMs?: number
  admissionDecisionMs?: number
  accountSelectionWaitMs?: number
  capacityUsedSlots?: number
  capacityTotalSlots?: number
  transportDecisionWaitMs?: number
  wsConnectMs?: number
  upstreamHeadersMs?: number
  firstEventMs?: number
  firstReasoningMs?: number
  firstTextMs?: number
  firstTokenMs?: number
  openaiProcessingMs?: number
  upstreamApiOverheadMs?: number
  upstreamEngineMs?: number
  upstreamModelTtftMs?: number
  upstreamModelGenerationMs?: number
  upstreamPreVisibleInferenceMs?: number
}

// Provider 私有观测字段；Core 字段由顶层 UsageRecord 提供，不再复制进 metadata。
export interface UsageRecordMetadata {
  [key: string]: unknown
}

export interface UsageTurnStateSummary {
  injected: boolean
  preview: string | null
  chars: number | null
  returnedChars: number | null
  returnedSame: boolean | null
  transport: string
}

export type UsageErrorOrigin = 'proxy' | 'upstream' | 'connection' | 'unknown'

export interface UsageListRecord {
  quotaCreditsUsed: boolean
  upstreamErrorMessage?: string | null
  retryAfterMs?: number | null
  platformIcon?: string | null
  clientStatusCode: number | null
  upstreamStatusCode: number | null
  errorOrigin: 'proxy' | 'upstream' | 'connection' | 'unknown'
  errorKind?: string | null
  websocketCloseCode?: number | null
  continuationUnavailableReason?: string | null
  upstreamConnectionExitReason?: string | null
  recovered?: boolean
  errorCode?: string | null
  errorMessage?: string | null
  outcome?: string
  clientApiKeyName?: string | null
  id: string
  provider: string | null
  authenticationKind: string | null
  accountId: string | null
  accountEmail: string | null
  accountName: string | null
  accountCustomName: string | null
  accountPlanType?: string | null
  accountPlanTypeDisplay?: string | null
  route: string
  model: string | null
  requestedModel: string | null
  upstreamModel: string | null
  turnState?: UsageTurnStateSummary | null
  serviceTier: string | null
  clientTransport: string
  upstreamTransport: string | null
  reasoningEffort: string | null
  effectiveReasoningEffort?: string | null
  reasoningPreset: string | null
  subagentKind: string | null
  compact: boolean
  tokenDetails: UsageTokenDetails
  billing: UsageBilling | null
  costCoverage?: UsageCostCoverage
  latencyDetails: UsageLatencyDetails
  firstTokenLatencyMs: number | null
  latencyMs: number | null
  createdAt: string
  createdAtDisplay: string
  clientIp: string | null
  userAgent: string | null
}

export interface UsageRecord {
  errorOrigin: 'proxy' | 'upstream' | 'connection' | 'unknown'
  errorKind?: string | null
  websocketCloseCode?: number | null
  continuationUnavailableReason?: string | null
  upstreamConnectionExitReason?: string | null
  recovered?: boolean
  errorCode?: string | null
  retryAfterMs?: number | null
  upstreamError?: UsageUpstreamError | null
  clientApiKeyName?: string | null
  id: string
  requestId: string
  clientApiKeyId: string | null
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
  protocol: string
  httpVersion: string | null
  clientStatusCode: number | null
  upstreamStatusCode: number | null
  websocketPool: { kind: string } | null
  imageGenerationRequested: boolean
  imageGenerationSucceeded: boolean | null
  latencyDetails: UsageLatencyDetails | null
  attemptIndex: number | null
  attemptCount: number
  responseId: string | null
  upstreamRequestId: string | null
  latencyMs: number | null
  firstTokenMs: number | null
  inputTokens: number | null
  outputTokens: number | null
  cachedTokens: number | null
  cacheWriteTokens: number | null
  reasoningTokens: number | null
  imageInputTokens: number | null
  imageOutputTokens: number | null
  message: string
  metadata: UsageRecordMetadata
  createdAt: string
  createdAtDisplay: string
  clientIp: string | null
  userAgent: string | null
  reasoningEffort: string | null
  effectiveReasoningEffort?: string | null
  reasoningPreset: string | null
  compact: boolean | null
  requestKind: string | null
  subagentKind: string | null
  tokenDetails: UsageTokenDetails
  billing: UsageBilling | null
  costs: UsageCost[]
  costCoverage: UsageCostCoverage
  firstTokenLatencyMs: number | null
  firstTokenLatencyMsDisplay: string
  latencyMsDisplay: string
  logicalOutcome: string
}

export interface UsageAttempt {
  id: string
  attemptIndex: number
  trigger: string
  provider: string
  model: string | null
  transport: string
  sendState: string
  outcome: string
  downstreamCommitted: boolean | null
  statusCode: number | null
  providerErrorCode: string | null
  failureClass: string | null
  costEstimateStatus: string
  estimatedCostAmount: string | null
  estimatedCostCurrency: string | null
  inputTokens: number | null
  outputTokens: number | null
  cachedTokens: number | null
  totalTokens: number | null
  firstTokenMs: number | null
  latencyMs: number | null
  credentialName: string | null
  accountId: string | null
  accountName: string | null
  accountEmail: string | null
  authenticationKind: string | null
  startedAt: string
  completedAt: string | null
}

export interface RequestTraceEvent {
  sequence: number
  lastSequence: number
  elapsedMs: number
  lastElapsedMs: number
  attemptIndex: number
  exchangeId: number | null
  stage: string
  count: number
  data: Record<string, unknown>
}

export interface RequestTrace {
  schemaVersion: number
  requestId: string
  startedAtUnixMs: number
  totalEvents: number
  droppedEvents: number
  maxEvents: number
  captureMode: string
  events: RequestTraceEvent[]
}

export interface RelatedRequest {
  requestId: string
  relation: 'recovered_by' | 'recovers'
  outcome: string
  completedAt: string | null
}

export interface ReplaySample {
  id: string
  logicalOutcome: string
  inputTokens: number | null
  cachedInputTokens: number | null
  uncachedInputTokens: number | null
}

export interface ReplayDiagnosis {
  failure: ReplaySample
  reason: string | null
  recovery: ReplaySample | null
  verified: boolean
  before: ReplaySample | null
  first: ReplaySample | null
  next: ReplaySample | null
  accountChanged: boolean | null
  cacheKeyEqual: boolean | null
  history: 'equal' | 'instructions' | 'tools' | 'message' | 'tool_result' | 'input' | null
}

export type UsageRecordDetail = UsageRecord & {
  replay?: ReplayDiagnosis | null
  trace: RequestTrace | null
  relatedRequests: RelatedRequest[]
  attempts: UsageAttempt[]
  /** 尝试列表是否完整；best-effort 下恒为 false。 */
  attemptsComplete: boolean
}

export interface UsageRecordsResponse {
  items: UsageListRecord[]
  currentPage: number
  pageSize: number
  total: number
}

export interface OpsErrorMetadata {
  source: string
  component: string
  attemptId: string | null
  accountLabel: string | null
  continuationAffinityHash: string | null
  continuationPreviousResponseIdHash: string | null
  continuationUnavailableReason: string | null
  upstreamConnectionId: string | null
  upstreamConnectionExitReason: string | null
  upstreamConnectionAgeMs: number | null
  upstreamConnectionIdleMs: number | null
  recoveryRequestId: string | null
  recoveredAt: string | null
  recoveryAttemptCount: number
  recoveryRetryDelayMs: number | null
  recoveryTotalLatencyMs: number | null
}

export interface OpsError {
  clientApiKeyName?: string | null
  id: string
  requestId: string | null
  clientApiKeyId: string | null
  kind: string
  operation: string
  protocol: string | null
  clientTransport: string | null
  provider: string | null
  authenticationKind: string | null
  accountId: string | null
  accountName: string | null
  accountEmail: string | null
  accountPlanType: string | null
  accountPlanTypeDisplay: string | null
  route: string
  model: string | null
  requestedModel: string | null
  upstreamModel: string | null
  serviceTier: string | null
  clientStatusCode: number | null
  upstreamStatusCode: number | null
  transport: string | null
  attemptIndex: number | null
  failureClass: string
  upstreamSendState: string | null
  providerErrorCode: string | null
  responseId: string | null
  upstreamRequestId: string | null
  latencyMs: number | null
  clientIp: string | null
  userAgent: string | null
  reasoningEffort: string | null
  effectiveReasoningEffort?: string | null
  reasoningPreset: string | null
  requestKind: string | null
  subagentKind: string | null
  compact: boolean | null
  message: string
  rawUpstreamError: string | null
  metadata: OpsErrorMetadata
  createdAt: string
  createdAtDisplay: string
}

export interface OpsErrorsResponse {
  items: OpsError[]
  currentPage: number
  pageSize: number
  total: number
}

export interface UsageSummaryResponse {
  analytics?: AnalyticsMetadata
  totalRequests: string
  inputTokens: string
  outputTokens: string
  cachedTokens: string
  cacheWriteTokens: string
  totalTokens: string
  averageLatencyMs: string
}

export interface UsageOverviewHealthPoint {
  bucket: string
  label: string
  totalRequests: number
  successRequests: number
  failedRequests: number
  cancelledRequests: number
  incompleteRequests: number
  callerErrorRequests: number
  errorRate: number | null
}

export interface UsageOverviewHealth {
  totalRequests: number
  successRequests: number
  failedRequests: number
  cancelledRequests: number
  incompleteRequests: number
  callerErrorRequests: number
  successRate: number | null
  completionRate: number
  requestChangeRate: number | null
  successRateChange: number | null
  points: UsageOverviewHealthPoint[]
}

export interface UsageOverviewLoad {
  averageConcurrency: number
  peakConcurrency: number
  admissionDecisionP95Ms: number | null
  accountSelectionWaitP95Ms: number | null
}

export interface UsageOverviewPerformanceMetrics {
  admissionDecisionP50Ms: number | null
  admissionDecisionP95Ms: number | null
  accountSelectionWaitP50Ms: number | null
  accountSelectionWaitP95Ms: number | null
  capacityUtilization: number | null
  capacityUtilizationP95: number | null
  latencyP50Ms: number | null
  latencyP95Ms: number | null
  latencyP99Ms: number | null
  firstTokenP50Ms: number | null
  firstTokenP95Ms: number | null
  firstTokenP99Ms: number | null
  outputThroughputP10: number | null
  outputThroughputP50: number | null
  outputThroughputP90: number | null
  load: UsageOverviewLoad
}

export interface UsageOverviewPerformancePoint extends UsageOverviewPerformanceMetrics {
  bucket: string
  label: string
}

export interface UsageOverviewPerformance extends UsageOverviewPerformanceMetrics {
  latencyCoverage: number
  firstTokenCoverage: number
  admissionDecisionCoverage: number
  accountSelectionWaitCoverage: number
  capacityCoverage: number
  points: UsageOverviewPerformancePoint[]
}

export interface UsageOverviewCostPoint {
  bucket: string
  label: string
  inputTokens: number
  outputTokens: number
  cachedTokens: number
  totalTokens: number
  estimatedCost: string | null
  standardCost: string | null
  noCacheCost: string | null
  cacheSavings: string | null
  cachedTokenRate: number
  cacheHitRequestRate: number | null
}

export interface UsageOverviewCost {
  estimatedCost: string | null
  standardCost: string | null
  noCacheCost: string | null
  cacheSavings: string | null
  tierPremium: string | null
  costPerRequest: string | null
  costPerSuccessfulRequest: string | null
  tokensPerRequest: number
  cachedTokenRate: number
  cacheHitRequestRate: number | null
  inputTokens: number
  outputTokens: number
  cachedTokens: number
  totalTokens: number
  points: UsageOverviewCostPoint[]
  coverage: UsageCostCoverage
}

export interface UsageInsightsOverviewResponse {
  analytics?: AnalyticsMetadata
  granularity: string
  health: UsageOverviewHealth
  performance: UsageOverviewPerformance
  cost: UsageOverviewCost
}

export interface UsageDiagnosticItem {
  providers: string[]
  platformIcon: string | null
  key: string
  name: string
  accountEmail: string | null
  authenticationKind?: string | null
  accountPlanType?: string | null
  accountPlanTypeDisplay?: string | null
  requestCount: number
  successCount: number
  errorCount: number
  errorRate: number | null
  requestShare: number
  averageLatencyMs: number | null
  latencyP95Ms: number | null
  firstTokenP95Ms: number | null
  nonCompletionCount: number
  nonCompletionRate: number
  retryCount: number
  retryRate: number
  impactScore: number
  estimatedCost: string | null
  costIncomplete: boolean
  attemptCount: number
  totalTokens: number
}

export interface UsageDiagnosticsResponse {
  analytics?: AnalyticsMetadata
  dimension: string
  items: UsageDiagnosticItem[]
  currentPage: number
  pageSize: number
  hasMore: boolean
}

// 请求参数类型：仅定义 API 边界的形状，调用方不依赖显式声明。
export interface UsageFilterParams {
  provider?: string
  accountId?: string
  accountIds?: string
  accountSearch?: string
  clientApiKeyId?: string
  groupId?: string
  requestId?: string
  responseId?: string
  upstreamRequestId?: string
  requestedModel?: string
  upstreamModel?: string
  upstreamMode?: string
  clientTransport?: string
  upstreamTransport?: string
  clientStatusCode?: number
  upstreamStatusCode?: number
  clientIp?: string
  minLatencyMs?: number
  maxLatencyMs?: number
  minFirstTokenMs?: number
  maxFirstTokenMs?: number
  cacheMatch?: string
  failureKind?: string
  errorCode?: string
  errorPhase?: string
  recovery?: string
  errorScope?: string
  route?: string
  search?: string
  startTime?: string
  endTime?: string
}

export interface UsageRangeQuery extends UsageFilterParams {
  startTime: string
  endTime: string
  provider?: string
  model?: string
  statusCode?: number
  search?: string
}

export interface UsageAccountOption {
  id: string
  email: string | null
  name: string | null
  customName: string | null
  deleted: boolean
}

export function getUsageAccountOptions(data: { startTime: string, endTime: string, search?: string }, options: RequestOptions = {}) {
  return request<UsageAccountOption[]>({
    url: '/api/admin/usage/account-options',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

interface PageQuery {
  currentPage: number
  pageSize: number
}

type UsagePageQuery = UsageRangeQuery & PageQuery & { recordStatus?: 'success' | 'error' | 'all', errorOrigin?: UsageErrorOrigin }

type OpsErrorPageQuery = UsagePageQuery

interface UsageDetailQuery {
  id: string
}

type UsageDiagnosticsQuery = UsageRangeQuery & {
  dimension: string
  currentPage?: number
  pageSize?: number
}

export function getUsageRecords(data: UsagePageQuery, options: RequestOptions = {}) {
  return request<UsageRecordsResponse>({
    url: '/api/admin/usage/records',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getOpsErrors(data: OpsErrorPageQuery, options: RequestOptions = {}) {
  return request<OpsErrorsResponse>({
    url: '/api/admin/operations/errors',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsageRecordDetail(data: UsageDetailQuery, options: RequestOptions = {}) {
  return request<UsageRecordDetail>({
    url: '/api/admin/usage/records/detail',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

type DiagnosticsDownloadParams = { requestId: string } | { errorId: string }

export function getRequestDiagnosticsBundle(data: DiagnosticsDownloadParams, options: RequestOptions = {}) {
  return request<Blob>({
    url: '/api/admin/usage/diagnostics/export',
    responseType: 'blob',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsageRecordSummary(data: UsageRangeQuery, options: RequestOptions = {}) {
  return request<UsageSummaryResponse>({
    url: '/api/admin/usage/records/summary',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsageRecordInsightsOverview(data: UsageRangeQuery, options: RequestOptions = {}) {
  return request<UsageInsightsOverviewResponse>({
    url: '/api/admin/usage/insights/overview',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsageRecordInsightsDiagnostics(data: UsageDiagnosticsQuery, options: RequestOptions = {}) {
  return request<UsageDiagnosticsResponse>({
    url: '/api/admin/usage/insights/diagnostics',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}
export type UsagePerformanceMetric = 'latency' | 'firstToken' | 'throughput' | 'load' | 'scheduling'
export type UsageCostMetric = 'cost' | 'savings' | 'cache'

export interface UsageMetricSeries<S, P = S> {
  summary: S
  points: { bucket: string, label: string, requestCount: number, value: P }[]
}

interface UsageLatencyPercentiles {
  p50Ms: number | null
  p95Ms: number | null
  p99Ms: number | null
}

type UsageCostSummary = Pick<UsageOverviewCost, 'estimatedCost' | 'cacheSavings' | 'tierPremium' | 'costPerSuccessfulRequest' | 'coverage'>

interface UsageMetricData {
  health: UsageOverviewHealth
  latency: UsageMetricSeries<UsageLatencyPercentiles>
  firstToken: UsageMetricSeries<UsageLatencyPercentiles>
  throughput: UsageMetricSeries<{ p10: number | null, p50: number | null, p90: number | null }>
  scheduling: UsageOverviewPerformance
  load: UsageMetricSeries<UsageOverviewLoad>
  cost: UsageMetricSeries<UsageCostSummary, { estimatedCost: string | null, noCacheCost: string | null }>
  savings: UsageMetricSeries<UsageCostSummary, string | null>
  cache: UsageMetricSeries<UsageCostSummary, { inputTokens: number, cachedTokenRate: number, cacheHitRequestRate: number | null }>
}

export type UsageMetricResponse<M extends keyof UsageMetricData> = {
  [K in M]: { analytics?: AnalyticsMetadata, granularity: string, metric: K, data: UsageMetricData[K] }
}[M]

export function getUsageHealth(data: UsageRangeQuery, options: RequestOptions = {}) {
  return request<UsageMetricResponse<'health'>>({
    url: '/api/admin/usage/insights/health',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsagePerformance<M extends UsagePerformanceMetric>(data: UsageRangeQuery & { metric: M }, options: RequestOptions = {}) {
  return request<UsageMetricResponse<M>>({
    url: '/api/admin/usage/insights/performance',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getUsageCost<M extends UsageCostMetric>(data: UsageRangeQuery & { metric: M }, options: RequestOptions = {}) {
  return request<UsageMetricResponse<M>>({
    url: '/api/admin/usage/insights/cost',
    timeout: OBSERVABILITY_TIMEOUT_MS,
    method: 'GET',
    params: data,
    ...options,
  })
}

export interface UsageUpstreamError {
  code: string | null
  errorType: string | null
  message: string | null
  param: string | null
  closeReason: string | null
  lastEventType: string | null
}
