import type { QualityRuleConfig } from '@/api/modules/quality-ops'

export function normalizeRecovery(config: QualityRuleConfig): QualityRuleConfig {
  if (config.recoveryAction == null)
    return config // Preserve legacy autoRestore until an explicit choice is made.
  const next = { ...config, autoRestore: false }
  if (next.recoveryAction !== 'apply_account_template') {
    delete next.recoveryTemplate
    return next
  }
  if (!next.recoveryTemplate)
    throw new Error('请选择恢复账号模板')
  if (next.failureAction === 'apply_account_template' && next.failureTemplate?.id === next.recoveryTemplate.id)
    throw new Error('恢复模板不能与异常处置模板相同')
  return next
}

export function recoverySummary(config: Pick<QualityRuleConfig, 'recoveryAction' | 'recoveryTemplate' | 'autoRestore'>): string {
  if (config.recoveryAction === 'apply_account_template')
    return `整轮通过后应用：${config.recoveryTemplate?.config.name ?? '未选择恢复模板'}`
  if (config.recoveryAction == null && config.autoRestore)
    return '保留旧版自动恢复'
  return '后续不恢复（保持原样）'
}
