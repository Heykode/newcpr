export const rotationOptions = [
  {
    label: '智能调度（推荐）',
    value: 'smart',
    description: '按负载、窗口用量、请求数和健康反馈评分，优先选择更空闲的账号',
  },
  {
    label: '额度重置优先',
    value: 'quota_reset_priority',
    description: '优先选择额度窗口更快重置的账号，适合在重置前消耗剩余额度',
  },
  {
    label: '轮询',
    value: 'round_robin',
    description: '在可用候选账号间按顺序轮转，分配结果最可预测',
  },
  {
    label: '智能粘性调度',
    value: 'sticky',
    description: '优先复用可用的粘性账号；没有粘性或粘性账号不可用时按智能调度选择',
  },
] as const

// 使用本地 API 的单位；Key 与账号队列的允许范围不同。
export const settingsLimits = {
  quotaResetToleranceMinutes: { min: 0, max: 1440 },
  refreshMarginSeconds: { min: 0, max: Number.MAX_SAFE_INTEGER },
  refreshConcurrency: { min: 0, max: 4_294_967_295 },
  maxConcurrentPerAccount: { min: 0, max: 4_294_967_295 },
  maxRpmPerAccount: { min: 0, max: 4_294_967_295 },
  openaiGuardianReservedConcurrency: { min: 0, max: 4_294_967_295 },
  sessionAffinityTtlHours: { min: 1, max: 720 },
  requestIntervalMs: { min: 0, max: Number.MAX_SAFE_INTEGER },
  responsesMaxDecompressedBodyBytes: { min: 1, max: 256 * 1024 * 1024 },
  maxWaitingPerKey: { min: 0, max: 1024 },
  keyQueueTimeoutSeconds: { min: 1, max: 120 },
  maxWaitingPerAccount: { min: 1, max: 1000 },
  accountQueueTimeoutSeconds: { min: 1, max: 120 },
  websocketMaxRetries: { min: 0, max: 100 },
  maxAccountSwitches: { min: 0, max: 31 },
  maxSameAccountRetries: { min: 0, max: 31 },
  maxRequestAttempts: { min: 1, max: 32 },
  maxRetryAfterSeconds: { min: 0, max: 4_294_967_295 },
  threshold: { min: 2, max: 1000 },
  windowSeconds: { min: 60, max: 3600 },
  durationSeconds: { min: 300, max: 604800 },
  maxAgeMs: { min: 1, max: Number.MAX_SAFE_INTEGER },
  fastPathBudgetMs: { min: 1, max: 15_000 },
  idleTimeoutMs: { min: 1, max: Number.MAX_SAFE_INTEGER },
  streamIdleTimeoutMs: { min: 0, max: Number.MAX_SAFE_INTEGER },
} as const

export function validSetting(value: number, bounds: { min: number, max: number }) {
  return Number.isSafeInteger(value) && value >= bounds.min && value <= bounds.max
}

export function validOverloadDelays(delays: string[]) {
  return delays.every(delay => /^\d+$/u.test(delay) && validSetting(Number(delay), settingsLimits.maxRetryAfterSeconds))
}
