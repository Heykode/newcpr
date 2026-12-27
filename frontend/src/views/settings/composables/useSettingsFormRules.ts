import type { useSettingsForm } from './useSettingsForm'
import type { FormRule, FormRules } from '@/components/base/BaseForm/types'
import { computed } from 'vue'
import { t } from '@/i18n'
import { protectionRulesError, protectionSettingsError, trimProtectionText } from '../components/error-protection/form'
import { settingsLimits, validOverloadDelays } from '../constants'
import { validWarmupExpressions, warmupScheduleBytes } from '../utils/warmup-schedule'

type SettingsForm = ReturnType<typeof useSettingsForm>['form']

// Official v3.37.2 field feedback, with the native settings API's units and bounds.
export function useSettingsFormRules(form: SettingsForm) {
  const integer = ({ min, max }: { min: number, max: number }, message = `请输入 ${min}–${max} 的整数`): FormRule => ({
    type: 'integer',
    required: true,
    min,
    max,
    trigger: ['blur', 'change'],
    message,
  })
  return computed<FormRules>(() => ({
    'refreshMarginSeconds': integer(settingsLimits.refreshMarginSeconds),
    'refreshConcurrency': integer(settingsLimits.refreshConcurrency),
    'maxConcurrentPerAccount': integer(settingsLimits.maxConcurrentPerAccount),
    'maxRpmPerAccount': integer(settingsLimits.maxRpmPerAccount),
    'openaiGuardianReservedConcurrency': integer(settingsLimits.openaiGuardianReservedConcurrency),
    'sessionAffinityTtlHours': integer(settingsLimits.sessionAffinityTtlHours),
    'requestIntervalMs': integer(settingsLimits.requestIntervalMs),
    'responsesMaxDecompressedBodyBytes': integer(settingsLimits.responsesMaxDecompressedBodyBytes),
    'requestTuning.maxWaitingPerKey': integer(settingsLimits.maxWaitingPerKey),
    'requestTuning.keyQueueTimeoutSeconds': integer(settingsLimits.keyQueueTimeoutSeconds),
    'requestTuning.maxWaitingPerAccount': integer(settingsLimits.maxWaitingPerAccount),
    'requestTuning.accountQueueTimeoutSeconds': integer(settingsLimits.accountQueueTimeoutSeconds),
    'requestTuning.websocketMaxRetries': integer(settingsLimits.websocketMaxRetries),
    'requestTuning.maxSameAccountRetries': integer(settingsLimits.maxSameAccountRetries, t('settings.form.invalidSameAccountRetries')),
    'requestTuning.maxAccountSwitches': integer(settingsLimits.maxAccountSwitches, t('settings.form.invalidSwitchLimit')),
    'requestTuning.maxRequestAttempts': integer(settingsLimits.maxRequestAttempts, t('settings.form.invalidRequestAttempts')),
    'requestTuning.maxRetryAfterSeconds': integer(settingsLimits.maxRetryAfterSeconds),
    'overloadRetryDelaysSeconds': {
      validator: (_rule, delays: string[]) => validOverloadDelays(delays),
      message: t('settings.form.invalidOverloadRetryDelays'),
      trigger: ['blur', 'change'],
    },
    'accountWarmupCron': [
      {
        validator: (_rule, expressions: string[]) => validWarmupExpressions(expressions, form.accountWarmupEnabled),
        message: '请输入有效的 Cron 表达式',
        trigger: ['blur', 'change'],
      },
      {
        validator: (_rule, expressions: string[]) => warmupScheduleBytes(expressions) <= 255,
        message: '总长度不能超过 255 字节',
        trigger: ['blur', 'change'],
      },
    ],
    'accountWarmupModel': {
      required: form.accountWarmupEnabled,
      whitespace: true,
      max: 128,
      transform: value => value.trim(),
      trigger: ['blur', 'change'],
      message: '请填写不超过 128 个字符的预热模型',
    },
    'sessionErrorProtection.threshold': integer(settingsLimits.threshold),
    'sessionErrorProtection.windowSeconds': integer(settingsLimits.windowSeconds),
    'sessionErrorProtection.durationSeconds': integer(settingsLimits.durationSeconds),
    'sessionErrorProtection.message': {
      required: true,
      pattern: /^\P{Cc}+$/u,
      max: 1024,
      transform: trimProtectionText,
      trigger: ['blur', 'change'],
      message: t('settings.errorProtection.invalidMessage'),
    },
    'sessionErrorProtection.rules': {
      trigger: [],
      validator: () => {
        const error = protectionSettingsError(form.sessionErrorProtection)
        return error ? new Error(error) : true
      },
    },
    'accountErrorProtection.threshold': integer(settingsLimits.threshold),
    'accountErrorProtection.windowSeconds': integer(settingsLimits.windowSeconds),
    'accountErrorProtection.durationSeconds': integer(settingsLimits.durationSeconds),
    'accountErrorProtection.probeModel': {
      pattern: /^\P{Cc}*$/u,
      max: 128,
      transform: trimProtectionText,
      trigger: ['blur', 'change'],
      message: '探测模型不可包含控制字符，最长 128 个字符',
    },
    'accountErrorProtection.rules': {
      trigger: [],
      validator: () => {
        const error = protectionRulesError(form.accountErrorProtection)
        return error ? new Error(error) : true
      },
    },
  }))
}
