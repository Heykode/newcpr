import type { RequestOptions } from '../request'
import type { ProviderRequestProfiles, ProviderRequestProfileUpdates } from '../types/request-profile'
import type { RequestLocation } from './proxies'
import type { CodexPrivacyPolicy } from './settings/privacy'
import type { AccountErrorProtection, SessionErrorProtection } from './settings/protection'
import request from '../request'

export type OverloadWaitAction = 'return_error' | 'switch_account' | 'retry_same_account'

export type RotationStrategy = 'smart' | 'quota_reset_priority' | 'round_robin' | 'sticky'

export interface ResetWindowWeights { fiveHour: number, weekly: number, monthly: number }
export interface QuotaResetConfig extends ResetWindowWeights { toleranceMinutes: number }

export function defaultResetWindowWeights(): ResetWindowWeights {
  return { fiveHour: 0, weekly: 0, monthly: 0 }
}

export interface SmartSchedulingConfig {
  loadWeight: number
  quotaWeight: number
  healthWeight: number
  latencyWeight: number
  resetWeight: number
  queueWeight: number
  resetWindowWeights: ResetWindowWeights
  preferHigherWeight: boolean
}

export function defaultSmartScheduling(): SmartSchedulingConfig {
  return {
    loadWeight: 1,
    quotaWeight: 0.8,
    healthWeight: 1,
    latencyWeight: 0.5,
    resetWeight: 0,
    queueWeight: 0,
    preferHigherWeight: false,
    resetWindowWeights: defaultResetWindowWeights(),
  }
}

export interface RequestTuning {
  smartScheduling: SmartSchedulingConfig
  maxAccountSwitches: number
  maxSameAccountRetries: number
  maxRequestAttempts: number
  websocketMaxRetries: number
  streamPrefetchBytes: number
  websocketFailureThreshold: number
  websocketFailureWindowMs: number
  websocketFailureOpenDurationMs: number
  rateLimitCooldownSeconds: number
  maxRetryAfterSeconds: number
  openaiLocationOverrideEnabled: boolean
  openaiRequestLocation: RequestLocation | null
  maxWaitingPerKey: number
  keyQueueTimeoutSeconds: number
  accountBusyWaitEnabled: boolean
  switchAccountOnQueueFailure: boolean
  maxWaitingPerAccount: number
  accountQueueTimeoutSeconds: number
}

export type RequestTuningOverrides = { accountErrorProtection?: AccountErrorProtection | null } & {
  [Key in keyof RequestTuning]?: RequestTuning[Key] | null
}

export type AccountAffinity = 'strict' | 'preferred'

export type OpenAiRequestCountry = { mode: 'follow_location' | 'default' | 'passthrough' } | { mode: 'custom', country: string }

export interface OpenAiRequestSettings {
  requestCountry: OpenAiRequestCountry
  correlationScope: 'client_account' | 'client_key'
  oauthGuardianReviewModel: boolean
  residency: string | null
  accountRoutingOverride: string | null
}
export interface OpenAiWebSocketPoolSettings {
  enabled: boolean
  maxAgeMs: number
  fastPathBudgetMs: number
  idleTimeoutMs: number
  streamIdleTimeoutMs: number
}
export function defaultOpenAiRequestSettings(): OpenAiRequestSettings {
  return { requestCountry: { mode: 'default' }, correlationScope: 'client_account', oauthGuardianReviewModel: true, residency: null, accountRoutingOverride: null }
}
export function defaultOpenAiWebSocketPool(): OpenAiWebSocketPoolSettings {
  return { enabled: true, maxAgeMs: 3300000, fastPathBudgetMs: 800, idleTimeoutMs: 300000, streamIdleTimeoutMs: 300000 }
}

export interface PromptRewriteRule {
  name: string
  providers: string[]
  matchMode: 'prefix' | 'regex'
  pattern: string
  replacement: string
}
export interface PromptRewritePreviewResult { matched: boolean, output: string }

export function previewPromptRewrite(rule: PromptRewriteRule, text: string, options: RequestOptions = {}) {
  return request<PromptRewritePreviewResult>({ url: '/api/admin/settings/prompt-rewrite/preview', method: 'POST', data: { rule, text }, ...options })
}

export interface RuntimeSettings {
  providerSettings: Record<string, Record<string, unknown>>
  promptRewriteRules: PromptRewriteRule[]
  providerRequestProfiles: ProviderRequestProfiles
  codexPrivacyPolicy: CodexPrivacyPolicy
  openaiRequestSettings: OpenAiRequestSettings
  openaiWebsocketPool: OpenAiWebSocketPoolSettings
  configRevision: number
  turnStateInjectionEnabled?: boolean
  turnStateModels?: string[]
  turnStateProbeProxyId?: string | null
  turnStateProbeConcurrency?: number
  responsesMaxDecompressedBodyBytes?: number
  accountAffinity: AccountAffinity
  migrateSessionOnAccountLoss: boolean
  requireCodexClient: boolean
  sessionErrorProtection: SessionErrorProtection
  modelMappings: Record<string, string>
  refreshMarginSeconds: number
  refreshConcurrency: number
  maxConcurrentPerAccount: number
  maxRpmPerAccount: number
  overloadWaitAction: OverloadWaitAction
  overloadRetryDelaysSeconds: number[]
  openaiGuardianReservedConcurrency: number
  accountWarmupEnabled: boolean
  accountWarmupCron: string
  accountWarmupModel: string | null
  codexQuotaOverdraftEnabled?: boolean
  codexQuotaOverdraftProbeModel?: string | null
  requestIntervalMs: number
  sessionAffinityTtlHours: number
  rotationStrategy: RotationStrategy
  quotaResetWindowWeights: QuotaResetConfig
  quotaResetWindowWeightsDefaults: QuotaResetConfig
  minCodexDesktopVersion: string | null
  minCodexCliVersion: string | null
  usageRetentionDays: number
  opsEventRetentionDays: number
  auditRetentionDays: number
  requestTuning?: RequestTuningOverrides
  requestTuningDefaults?: Partial<RequestTuning>
  updatedAt: string
}

export type ClientArchitecture = 'x64' | 'arm64'
export type ClientDownloadSource = 'microsoft_store' | 'official_openai'

export interface ClientDownloadPackage {
  architecture: ClientArchitecture
  source: ClientDownloadSource
  version: string | null
  fileName: string
  sizeBytes: number | null
  downloadUrl: string
  expiresAt: string | null
}

export interface CodexDesktopWindowsDownloads {
  resolvedAt: string
  cached: boolean
  warning: string | null
  packages: ClientDownloadPackage[]
}

export interface AdminApiKeyStatus {
  exists: boolean
}

export interface RegeneratedAdminApiKey {
  key: string
}

export interface DeletedAdminApiKey {
  message: string
}

export function getSettings(options: RequestOptions = {}) {
  return request<RuntimeSettings>({
    url: '/api/admin/settings',
    method: 'GET',
    ...options,
  })
}

type UpdateSettingsParam = Omit<RuntimeSettings, 'updatedAt' | 'requestTuningDefaults' | 'quotaResetWindowWeightsDefaults' | 'providerRequestProfiles'> & { providerRequestProfiles?: ProviderRequestProfileUpdates }

export function updateSettings(data: UpdateSettingsParam, options: RequestOptions = {}) {
  return request<RuntimeSettings>({
    url: '/api/admin/settings/update',
    method: 'POST',
    data,
    ...options,
  })
}

export function getAdminApiKeyStatus(options: RequestOptions = {}) {
  return request<AdminApiKeyStatus>({
    url: '/api/admin/settings/admin-api-key',
    method: 'GET',
    ...options,
  })
}

export function regenerateAdminApiKey(options: RequestOptions = {}) {
  return request<RegeneratedAdminApiKey>({
    url: '/api/admin/settings/admin-api-key/regenerate',
    method: 'POST',
    ...options,
  })
}

export function deleteAdminApiKey(options: RequestOptions = {}) {
  return request<DeletedAdminApiKey>({
    url: '/api/admin/settings/admin-api-key/delete',
    method: 'POST',
    ...options,
  })
}

interface CodexDesktopWindowsDownloadsParams {
  refresh?: boolean
}

export function getCodexDesktopWindowsDownloads(data: CodexDesktopWindowsDownloadsParams = {}, options: RequestOptions = {}) {
  return request<CodexDesktopWindowsDownloads>({
    url: '/api/admin/settings/client-downloads/codex-desktop/windows',
    method: 'GET',
    params: data.refresh ? { refresh: true } : undefined,
    ...options,
  })
}
