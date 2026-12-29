import type { RequestOptions } from '../request'
import type { AccountGroupRef } from './account-groups'
import type { QualityMonitoring } from './quality-ops'
import { API_BASE_URL } from '../constants'
import request from '../request'

export type AccountStatus
  = 'normal' | 'quota_paused' | 'quota_exhausted' | 'rate_limited' | 'disabled' | 'error'

export type AccountConcurrencyPool = 'shared' | 'reserved' | 'quality'
export interface AccountConcurrencyPage {
  items: { leaseId?: string, expiresAtMs: number, detail: { requestId: string, clientKeyId: string, model: string | null, clientIp: string | null, startedAtMs: number } | null }[]
  total: number
  page: number
  pageSize: number
}

interface AccountConcurrencyParams {
  accountId: string
  pool: AccountConcurrencyPool
  page: number
  pageSize: number
}

export function getAccountConcurrency(data: AccountConcurrencyParams, options: RequestOptions = {}) {
  return request<AccountConcurrencyPage | null>({ url: '/api/admin/accounts/concurrency', method: 'GET', params: data, ...options })
}

export type AccountErrorReason
  = 'account_unverified'
    | 'access_token_expired'
    | 'credential_expired'
    | 'credential_invalid'
    | 'account_banned'

export interface AccountQuotaWindow {
  accountWide: boolean
  key: string
  group: string
  limitId: string | null
  limitName: string | null
  role: 'primary' | 'secondary' | 'monthly' | null
  windowSeconds: number | null
  labelDisplay: string
  windowLabelDisplay: string
  usedPercent: number | null
  usedPercentDisplay: string
  limitReached: boolean
  localUsage?: unknown
  groupDeniedUntil?: string
  groupDeniedUntilDisplay?: string
  resetAt?: string | null
  resetAtDisplay: string
}

export interface AccountQuotaCredits {
  hasCredits: boolean
  unlimited: boolean
  balance: string | null
}

export type CodexQuotaOverdraftStatus
  = 'pending' | 'passed' | 'inconclusive' | 'failed' | 'recovered'

export interface CodexQuotaOverdraftStats {
  requests: number
  requestsDisplay: string
  tokens: number
  tokensDisplay: string
  costUsd: string
  costUsdDisplay: string
}

export interface CodexQuotaOverdraftWindow {
  windowKey: string
  active: boolean
  startedAt: string | null
  recoverAt: string | null
  stats: CodexQuotaOverdraftStats | null
}

export interface CodexQuotaOverdraftState {
  status: CodexQuotaOverdraftStatus
  quotaWindow: string | null
  probeModel: string | null
  attempts: number
  attemptLimit: number
  reasonCode: string | null
  testedAt: string | null
  retryAt: string | null
  recoverAt: string | null
  windows: CodexQuotaOverdraftWindow[]
}

export interface AccountQuota {
  modelRateLimits: { model: string, until: string, untilDisplay: string }[]
  pausedWindows: string[]
  refreshedAtDisplay: string
  refreshedAtRelative?: import('../time').RelativeTimeView | null
  limitReached: boolean
  // 429 临时限流（Redis 冷却）到期时间；非限流中为 null。
  rateLimitedUntil: string | null
  windows: AccountQuotaWindow[]
  credits: AccountQuotaCredits | null
  overdraft?: CodexQuotaOverdraftState | null
}

export interface AccountCurrencyCost {
  currency: string
  estimatedAmount: string
  estimatedAmountDisplay: string
}

export interface AccountPurchaseUpdate {
  amountCny?: string | null
  salePriceCnyPerUsd?: string | null
  cycleStart?: string | null
}

export interface AccountPurchaseCost {
  amountCny: string | null
  salePriceCnyPerUsd?: string | null
  profitCny?: string | null
  cycleAnchor: string | null
  periodStart: string | null
  periodEnd: string | null
  usageUsd: string
  breakevenCnyPerUsd: string | null
  historyComplete: boolean
  historyCompleteFrom: string | null
}

export interface AccountModelUsage {
  model: string
  requestCount: number
  requestCountDisplay: string
  successRate: number | null
  successRateDisplay: string
  inputTokens: number | null
  inputTokensDisplay: string
  outputTokens: number | null
  outputTokensDisplay: string
  cachedTokens: number | null
  cachedTokensDisplay: string
  imageInputTokens: number | null
  imageInputTokensDisplay: string
  imageOutputTokens: number | null
  imageOutputTokensDisplay: string
  imageRequestCount: number
  imageRequestCountDisplay: string
  imageRequestFailedCount: number
  imageRequestFailedCountDisplay: string
  totalTokens: number | null
  totalTokensDisplay: string
  billingAmountUsd: string | null
  billingAmountUsdDisplay: string
  costEstimateStatus: string
  knownCostCount: number
  partialCostCount: number
  unknownCostCount: number
  costs: AccountCurrencyCost[]
  lastUsedAt: string | null
  lastUsedAtDisplay: string
}

export interface AccountUsage {
  windowKind: 'general' | 'daily' | 'recent_week' | 'weekly' | 'monthly' | 'quota'
  windowLabelDisplay: string
  quotaWindow: {
    key: string
    period: 'daily' | 'recent_week' | 'weekly' | 'monthly'
    usedPercent: number | null
    resetAt: string | null
    estimatedUsd: number | null
    remainingUsd: number | null
  } | null
  requestCount: number | null
  requestCountDisplay: string
  inputTokens: number | null
  inputTokensDisplay: string
  outputTokens: number | null
  outputTokensDisplay: string
  cachedTokens: number | null
  cachedTokensDisplay: string
  reasoningTokens: number | null
  reasoningTokensDisplay: string
  imageInputTokens: number | null
  imageInputTokensDisplay: string
  imageOutputTokens: number | null
  imageOutputTokensDisplay: string
  imageRequestCount: number | null
  imageRequestCountDisplay: string
  imageRequestFailedCount: number | null
  imageRequestFailedCountDisplay: string
  totalTokens: number | null
  totalTokensDisplay: string
  createdTokens: number | null
  createdTokensDisplay: string
  readTokens: number | null
  readTokensDisplay: string
  lastUsedAt: string | null
  lastUsedAtDisplay: string
  costEstimateStatus: string
  knownCostCount: number | null
  partialCostCount: number | null
  unknownCostCount: number | null
  costs: AccountCurrencyCost[]
  models: AccountModelUsage[]
}

export interface AccountModelAccess {
  mode: 'all' | 'allowlist' | 'denylist'
  models: string[]
}

export interface AccountHealthBucket {
  key: string
  startAt: string
  requestCount: number
  successCount: number
  errorCount: number
  inFlightCount: number
  nonCompletionCount: number
}

export interface AccountQuotaBucketSettings {
  limitPercent: number | null
  warmup: { model: string } | null
}

export type DaybreakTier = 'blue' | 'red'

export interface AccountCapabilities {
  credentialRefresh: boolean
  reauthorize: boolean
  credentialExport: boolean
  modelCatalogDownload: boolean
  quotaSettingsSupported: boolean
  quotaCredits: boolean
  quota: boolean
  quotaRefresh: boolean
  quotaForecast: boolean
  profile: boolean
  subscription: boolean
  avatar: boolean
  resetCredits: boolean
  devices: boolean
  automaticReset: boolean
  consumeResetCredit: boolean
}

export interface AccountConnection {
  transport: 'http' | 'prefer_websocket'
  credentialRevision: number
}

export interface AccountProxySummary {
  name: string
  enabled: boolean
  detectedLocation: import('./proxies').OutboundProxyRecord['detectedLocation']
  lastTestSuccess: boolean | null
  exitIpv4: string | null
  exitIpv6: string | null
  locationStatus: string
}

export interface Account {
  connection?: AccountConnection
  daybreak?: DaybreakTier[]
  scheduleDuty?: 'onDuty' | 'offDuty' | 'quotaReached'
  platformIcon?: string | null
  capabilities?: AccountCapabilities
  credentialProxyId?: string | null
  quotaSettings: Record<string, AccountQuotaBucketSettings>
  quotaSettingsSupported: boolean
  autoUseQuotaCredits: boolean
  errorProtection?: { until: string, requiresProbe: boolean, rules: { id: string, name: string }[] } | null
  customName?: string | null
  outboundProxyId?: string | null
  outboundProxyEndpoint: string | null
  outboundProxySummary?: AccountProxySummary | null
  effectiveEgressMode?: string | null
  id: string
  name: string
  provider: string
  resourceRef: string
  monitorBinding?: string
  email: string | null
  accountId: string | null
  userId: string | null
  label: string | null
  planType: string | null
  planTypeDisplay: string
  authenticationKind: string
  hasRefreshToken: boolean
  reloginCount: number
  lastReloginAt: string | null
  status: AccountStatus
  errorReason: AccountErrorReason | null
  errorMessage: string | null
  enabled: boolean
  turnStateInjectionEnabled: boolean
  requestProxySource?: import('@/utils/request-proxy-source').RequestProxySource
  qualityMonitoring?: QualityMonitoring | null
  turnState?: {
    enabled?: boolean
    requiredModels: string[]
    readyModels: { model: string, expiresAt: string }[]
    models?: {
      model: string
      refreshStatus: 'missing' | 'ready' | 'queued' | 'refreshing' | 'cooldown' | 'failed'
      probeAttempts?: number
      probeTotalAttempts?: number
      probeCooldownUntil?: string | null
      probeRetryFromUpstream?: boolean | null
      probeHttpStatus?: number | null
      probeErrorCode?: string | null
      probeReturnedLength?: number | null
      successfulProbeAttempt?: number | null
      lastProbeReason?: string | null
      active: { chars: number, capturedAt?: string | null, expiresAt: string } | null
      standby: { chars: number, capturedAt?: string | null, expiresAt: string } | null
    }[]
  } | null
  inFlight: number | null
  concurrencyLimit: number | null
  rpmLimit?: number | null
  effectiveConcurrencyLimit: number
  weight: number
  modelAccess?: AccountModelAccess
  accessTokenExpiresAt: string | null
  accessTokenExpiresAtDisplay: string | null
  refreshTokenExpiresAt: string | null
  nextRefreshAt: string | null
  addedAt: string
  addedAtDisplay: string
  updatedAt: string
  updatedAtDisplay: string
  quota: AccountQuota
  usage: AccountUsage
  // 兼容尚未提供累计消费的旧后端。
  cumulativeCosts?: AccountCurrencyCost[]
  purchaseCost?: AccountPurchaseCost | null
  healthTimeline: AccountHealthBucket[]
  groups: AccountGroupRef[]
}

export interface AccountQuotaForecast {
  period: 'weekly' | 'monthly'
  targetDays: number
  extrapolated: boolean
  source: {
    label: string
    usedPercent: number | null
    usedPercentDisplay: string
    observedAt: string | null
    observedAtDisplay: string
    resetAt: string
    tokensDisplay: string
    usdDisplay: string
  } | null
  unavailableReason: string | null
  lowSample: boolean
  incompleteCost: boolean
  incompleteTokens: boolean
  estimatedTokens: number | null
  estimatedTokensDisplay: string
  estimatedUsd: number | null
  estimatedUsdDisplay: string
  remainingTokens: number | null
  remainingTokensDisplay: string
  remainingUsd: number | null
  remainingUsdDisplay: string
}

export interface AccountQuotaForecastResponse {
  accountId: string
  generatedAt: string
  forecasts: AccountQuotaForecast[]
}

export interface AccountPageMeta {
  page: number
  pageSize: number
  total: number
  totalPages: number
}

export interface AccountSummary {
  quotaPaused: number
  total: number
  normal: number
  codexQualityNormal: number
  quotaExhausted: number
  rateLimited: number
  disabled: number
  error: number
}

export interface AccountListResponse {
  items: Account[]
  page: AccountPageMeta
  summary: AccountSummary
}

export interface AccountRefreshResponse {
  account: Account
  result?: string
  error?: string
}

export interface AccountQuotaResponse {
  account: Account
}

export interface AccountProfileStatisticsSummary {
  totalTextTokens: number | null
  peakTokens: number | null
  longestTaskDurationMs: number | null
  currentStreakDays: number | null
  longestStreakDays: number | null
}

export interface AccountProfileDailyUsage {
  date: string
  tokens: number
}

export interface AccountProfileInvocation {
  type: string
  pluginId: string | null
  pluginName: string | null
  skillId: string | null
  skillName: string | null
  usageCount: number | null
}

export interface AccountProfileActivityInsights {
  fastModePercent: number | null
  reasoningEffort: string | null
  reasoningEffortPercent: number | null
  skillsExplored: number | null
  totalSkillsUsed: number | null
  totalThreads: number | null
  invocations: AccountProfileInvocation[] | null
}

export interface AccountSubscription {
  startsAt: string | null
  startsAtDisplay: string | null
  expiresAt: string | null
  expiresAtDisplay: string | null
  planType: string | null
  planTypeDisplay: string | null
  isActive: boolean | null
  isDelinquent: boolean | null
  delinquentSince: string | null
  delinquentSinceDisplay: string | null
  graceEndsAt: string | null
  graceEndsAtDisplay: string | null
  willRenew: boolean | null
  billingPeriod: string | null
  billingCurrency: string | null
  observedAt: string
  observedAtDisplay: string
}

export interface AccountProfileStatisticsResponse {
  displayName: string | null
  username: string | null
  imageUrl: string | null
  hasStatsError: boolean
  summary: AccountProfileStatisticsSummary
  dailyUsage: AccountProfileDailyUsage[] | null
  activityInsights: AccountProfileActivityInsights
}

export interface AccountPersonalInfoResponse {
  profile: AccountProfileStatisticsResponse | null
  profileError: string | null
  subscription: AccountSubscription | null
}

export interface AccountResetCredit {
  id: string
  status: string | null
  title: string | null
  expiresAt: string | null
  resetType: string | null
}

export interface AccountResetCreditsResponse {
  pending?: { redeemRequestId: string, creditId: string | null, retryAfter: string } | null
  availableCount: number
  credits: AccountResetCredit[]
}

export interface AccountResetCreditResultResponse {
  code: string
  credit: AccountResetCredit | null
}

export interface AccountModelsResponse {
  models: Array<{ id: string, label: string, daybreak?: DaybreakTier[] }>
  observedAt?: string | null
  observedAtDisplay?: string
}

export interface AccountModelCatalogResponse {
  modelCount: number
  observedAt: string
  catalog: { models: Array<Record<string, unknown>> }
}

export interface AccountImportResponse {
  importedCount: number
  accountIds: string[]
}

export type ImportItemStatus = 'pending' | 'running' | 'succeeded' | 'failed' | 'unknown' | 'skipped'

export interface AccountImportTask {
  taskId: string
  createdAt: string
  finishedAt: string | null
  stopRequested: boolean
  total: number
  counts: Record<ImportItemStatus, number> & { importedAccounts: number }
}

export interface AccountImportTaskItem {
  index: number
  provider: string
  status: ImportItemStatus
  accountIds: string[]
  accountEmails?: Record<string, string | null>
  message: string | null
}

export interface AccountImportTaskDetail extends AccountImportTask {
  items: AccountImportTaskItem[]
}

export interface AccountOAuthCompleteResponse {
  accountId: string
}

export interface AccountUpdateResponse {
  accountId: string
  configRevision: number
}

export interface AccountBatchUpdateResponse {
  accountIds: string[]
  configRevision: number
}

export interface AccountDeletionResponse {
  deletedCount: number
  accountIds: string[]
}

export interface AccountOAuthStartResponse {
  flowId: string
  authorizationUrl: string
  expiresAt: string
}

// 请求参数类型：仅定义 API 边界的形状，调用方不依赖显式声明。
interface AccountListParams {
  page: number
  pageSize: number
  search?: string
  provider?: string
  status?: string
  planType?: string
  groupId?: string
  sortBy?: string
  sortDirection?: string
}

export interface AccountIdParam {
  accountId: string
}

interface AccountResetCreditConsumeParam extends AccountIdParam {
  creditId?: string
  redeemRequestId: string
}

interface AccountUpdateParam {
  connection?: AccountConnection
  platformIcon?: string
  credentialProxyId?: string | null
  purchaseCost?: AccountPurchaseUpdate
  egressMode?: string | null
  customName?: string | null
  outboundProxyId?: string
  accountId: string
  enabled: boolean
  turnStateInjectionEnabled?: boolean
  requestProxySource?: import('@/utils/request-proxy-source').RequestProxySource
  concurrencyLimit: number | null
  rpmLimit?: number | null
  weight: number
  modelAccess?: AccountModelAccess
  groupIds: string[]
}

interface AccountBatchUpdateParam {
  credentialProxyId?: string | null
  platformIcon?: string
  quotaSettings?: Record<string, AccountQuotaBucketSettings>
  autoUseQuotaCredits?: boolean
  purchaseCost?: AccountPurchaseUpdate
  egressMode?: string | null
  customName?: string | null
  outboundProxyId?: string
  accountIds: string[]
  enabled?: boolean
  turnStateInjectionEnabled?: boolean
  requestProxySource?: import('@/utils/request-proxy-source').RequestProxySource
  concurrencyLimit?: number | null
  rpmLimit?: number | null
  weight?: number
  modelAccess?: AccountModelAccess
  groupIds?: string[]
}

interface AccountDeleteParams {
  deleteRelogin?: boolean
  provider: string
  accountIds: string[]
}

export interface AccountImportSettings {
  preserveBlankScheduling?: boolean
  defaultExitForNewOnly?: boolean
  platformIcon?: string
  credentialProxyId?: string | null
  purchaseCost?: AccountPurchaseUpdate
  clearOutboundProxy?: boolean
  egressMode?: string | null
  customName?: string
  enabled: boolean
  turnStateInjectionEnabled?: boolean
  requestProxySource?: import('@/utils/request-proxy-source').RequestProxySource
  concurrencyLimit: number | null
  rpmLimit?: number | null
  weight: number | null
  modelAccess?: AccountModelAccess
  groupIds: string[]
}

interface AccountImportParam {
  template?: import('./account-templates').AccountTemplateSelection
  qualityTemplate?: Pick<import('./quality-ops').QualityRuleTemplate, 'id' | 'revision'>
  templateSettingsOverride?: boolean
  outboundProxyId?: string
  settings?: AccountImportSettings
  provider: string
  data: unknown
}

interface AccountImportTaskIdParam {
  taskId: string
}

interface CreateAccountImportTaskParam {
  submissionId: string
  items: AccountImportParam[]
}

interface AccountOAuthStartParam {
  credentialProxyId?: string | null
  outboundProxyId?: string
  provider: string
  name: string
  accountId?: string
}

interface AccountOAuthCompleteParam {
  settings?: AccountImportSettings
  provider: string
  flowId: string
  callbackUrl: string
}

interface AccountExportParam {
  accountIds: string
  confirm: string
}

export function getAccounts(data: AccountListParams, options: RequestOptions = {}) {
  return request<AccountListResponse>({
    url: '/api/admin/accounts',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function exportAccounts(data: AccountExportParam, options: RequestOptions = {}) {
  return request<{ fileName?: string }>({
    url: '/api/admin/accounts/export',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function refreshAccount(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountRefreshResponse>({
    url: '/api/admin/accounts/refresh',
    method: 'POST',
    data,
    ...options,
  })
}

export function requestAccountTurnStateProbe(
  data: AccountIdParam & { modelId: string },
  options: RequestOptions = {},
) {
  return request<{ status: 'queued' | 'already_running' }>({
    url: '/api/admin/accounts/turn-state/probe',
    method: 'POST',
    data,
    ...options,
  })
}

export function recoverAccount(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountRefreshResponse>({
    url: '/api/admin/accounts/recover',
    method: 'POST',
    data,
    ...options,
  })
}

export function getAccountSubscription(data: AccountIdParam & { expectedProxyId?: string }, options: RequestOptions = {}) {
  return request<AccountSubscription | null>({
    url: '/api/admin/accounts/subscription',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getAccountPersonalInfo(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountPersonalInfoResponse>({
    url: '/api/admin/accounts/personal-info',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function getAccountQuotaForecast(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountQuotaForecastResponse>({
    url: '/api/admin/accounts/quota-forecast',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function accountProfileAvatarUrl(accountId: string, sourceUrl: string) {
  const params = new URLSearchParams({
    accountId,
    version: stableAvatarVersion(sourceUrl),
  })
  return `${API_BASE_URL}/api/admin/accounts/profile-avatar?${params.toString()}`
}

function stableAvatarVersion(value: string) {
  let hash = 0
  for (const character of value)
    hash = (hash * 33 + (character.codePointAt(0) ?? 0)) % 2_147_483_647
  return hash.toString(36)
}

export function getAccountQuota(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountQuotaResponse>({ url: '/api/admin/accounts/quota', method: 'GET', params: data, ...options })
}

export function refreshAccountQuota(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountQuotaResponse>({
    url: '/api/admin/accounts/quota/refresh',
    method: 'POST',
    data,
    ...options,
  })
}

export function getAccountResetCredits(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountResetCreditsResponse>({
    url: '/api/admin/accounts/reset-credits',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function consumeAccountResetCredit(data: AccountResetCreditConsumeParam, options: RequestOptions = {}) {
  return request<AccountResetCreditResultResponse>({
    url: '/api/admin/accounts/reset-credits',
    method: 'POST',
    data,
    ...options,
  })
}

export function getAccountModels(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountModelsResponse>({
    url: '/api/admin/accounts/models',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function refreshAccountModels({ accountId, provider }: AccountIdParam & { provider?: string }, options: RequestOptions = {}) {
  return request<AccountModelsResponse>({
    url: '/api/admin/accounts/models/refresh',
    method: 'POST',
    data: { accountId },
    // OpenAI 由上游正文进度决定超时，弹窗通过 signal 取消等待
    timeout: provider === 'openai'
      ? 0
      : undefined,
    ...options,
  })
}

export function getAccountModelCatalog(data: AccountIdParam, options: RequestOptions = {}) {
  return request<AccountModelCatalogResponse>({
    url: '/api/admin/accounts/models/catalog',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function importAccounts(data: AccountImportParam, options: RequestOptions = {}) {
  return request<AccountImportResponse>({
    url: '/api/admin/accounts/import',
    method: 'POST',
    data,
    ...options,
  })
}

export function createAccountImportTask(data: CreateAccountImportTaskParam) {
  return request<AccountImportTask>({
    url: '/api/admin/accounts/import-tasks',
    method: 'POST',
    data,
  })
}

export function getAccountImportTasks(options: RequestOptions = {}) {
  return request<AccountImportTaskListResponse>({
    url: '/api/admin/accounts/import-tasks',
    method: 'GET',
    ...options,
  })
}

interface AccountImportTaskListResponse {
  items: AccountImportTask[]
}

export function getAccountImportTask(data: AccountImportTaskIdParam, options: RequestOptions = {}) {
  return request<AccountImportTaskDetail>({
    url: '/api/admin/accounts/import-tasks/detail',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function stopAccountImportTask(data: AccountImportTaskIdParam) {
  return request<AccountImportTaskDetail>({
    url: '/api/admin/accounts/import-tasks/stop',
    method: 'POST',
    data,
  })
}

export function updateAccount(data: AccountUpdateParam, options: RequestOptions = {}) {
  return request<AccountUpdateResponse>({
    url: '/api/admin/accounts/update',
    method: 'POST',
    data,
    ...options,
  })
}

export const MAX_ACCOUNT_BATCH_UPDATE = 1000
export const MAX_ACCOUNT_DELETE_EXPORT = 200

export function batchUpdateAccounts(data: AccountBatchUpdateParam, options: RequestOptions = {}) {
  return request<AccountBatchUpdateResponse>({
    url: '/api/admin/accounts/batch-update',
    method: 'POST',
    data,
    ...options,
  })
}

export function deleteAccounts(data: AccountDeleteParams, options: RequestOptions = {}) {
  return request<AccountDeletionResponse>({
    url: '/api/admin/accounts/delete',
    method: 'POST',
    data,
    ...options,
  })
}

export function startAccountOAuth(data: AccountOAuthStartParam, options: RequestOptions = {}) {
  return request<AccountOAuthStartResponse>({
    url: '/api/admin/accounts/oauth/start',
    method: 'POST',
    data,
    ...options,
  })
}

export function completeAccountOAuth(data: AccountOAuthCompleteParam, options: RequestOptions = {}) {
  return request<AccountOAuthCompleteResponse>({
    url: '/api/admin/accounts/oauth/complete',
    method: 'POST',
    data,
    ...options,
  })
}

export { queryAccountSchedules, updateAccountSchedules } from './accounts/schedules'
export type { AccountDailyShift, AccountSchedulePolicy, AccountScheduleTargetChange, ScheduleAccount, ScheduleGroup, ScheduleItem, SchedulePageQuery, ScheduleScope, ScheduleSummary } from './accounts/schedules'
