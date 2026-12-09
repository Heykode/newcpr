import type { QualityRuleConfig } from '@/api/modules/quality-ops'
import { CANDY_PROMPT, CANDY_REFERENCE_ANSWER, DEFAULT_JUDGE_PROMPT } from './presets'
import { DEFAULT_QUALITY_INTERVAL_SECONDS } from './schedule'

export function newQualityConfig(timezone: string): QualityRuleConfig {
  return {
    detectionMode: 'state_probe',
    accountId: '',
    model: 'gpt-6-astra',
    enabled: true,
    intervalSeconds: DEFAULT_QUALITY_INTERVAL_SECONDS,
    exceptionIntervalSeconds: null,
    cron: '',
    timezone,
    repetitions: 1,
    prompt: CANDY_PROMPT,
    referenceAnswer: CANDY_REFERENCE_ANSWER,
    reasoningEffort: null,
    judgeGroupId: '',
    judgeModel: '',
    judgePrompt: DEFAULT_JUDGE_PROMPT,
    // Remediation still requires the administrator's explicit template selection.
    failureAction: 'none',
    failureTemplate: null,
    failureGroupIds: [],
    autoRestore: false,
    recoveryAction: 'none',
    recoveryTemplate: null,
    excelFailureThreshold: 2,
  }
}

export function qualityConfigDraft(config: Partial<QualityRuleConfig>, timezone: string): QualityRuleConfig {
  return {
    ...newQualityConfig(timezone),
    ...config,
    recoveryAction: config.recoveryAction,
    recoveryTemplate: config.recoveryTemplate,
    detectionMode: config.detectionMode ?? 'answer',
    model: config.model ?? '',
    intervalSeconds: config.intervalSeconds ?? null,
    excelFailureThreshold: config.excelFailureThreshold ?? 1,
    failureGroupIds: [...(config.failureGroupIds ?? [])],
  }
}
