import type { QualityRule, QualityRuleConfig } from '@/api/modules/quality-ops'
import { usesFailureThreshold } from './failure-actions'
import { normalizeRecovery } from './recovery-actions'

export const qualityEditableFields = [
  'enabled',
  'intervalSeconds',
  'exceptionIntervalSeconds',
  'detectionMode',
  'model',
  'reasoningEffort',
  'repetitions',
  'prompt',
  'referenceAnswer',
  'judgeGroupId',
  'judgeModel',
  'judgePrompt',
  'failureAction',
  'failureTemplate',
  'failureGroupIds',
  'recoveryAction',
  'excelFailureThreshold',
] as const satisfies readonly (keyof QualityRuleConfig)[]

export type QualityEditableField = typeof qualityEditableFields[number]
export type QualityPatch = Partial<Pick<QualityRuleConfig, QualityEditableField | 'recoveryTemplate' | 'autoRestore'>>

const answerFields = new Set<QualityEditableField>([
  'reasoningEffort',
  'repetitions',
  'prompt',
  'referenceAnswer',
  'judgeGroupId',
  'judgeModel',
  'judgePrompt',
])

export function buildQualityPatch(fields: readonly QualityEditableField[], draft: QualityRuleConfig): QualityPatch {
  const patch: QualityPatch = {}
  for (const field of qualityEditableFields) {
    if (fields.includes(field))
      Object.assign(patch, { [field]: Array.isArray(draft[field]) ? [...draft[field]] : draft[field] })
  }
  if (fields.includes('recoveryAction')) {
    patch.recoveryAction = draft.recoveryAction ?? (draft.autoRestore ? undefined : 'none')
    patch.recoveryTemplate = draft.recoveryTemplate
    patch.autoRestore = false
  }
  return patch
}

export function applyQualityPatch(source: QualityRuleConfig, patch: QualityPatch): QualityRuleConfig {
  const next = { ...source, failureGroupIds: [...source.failureGroupIds] }
  const mode = patch.detectionMode ?? source.detectionMode
  const action = patch.failureAction ?? source.failureAction
  for (const field of qualityEditableFields) {
    if (!Object.hasOwn(patch, field))
      continue
    if (mode === 'state_probe' && answerFields.has(field))
      continue
    if (field === 'failureGroupIds' && action !== 'remove_groups')
      continue
    if (field === 'excelFailureThreshold' && !usesFailureThreshold(action))
      continue
    if (field === 'failureTemplate' && action !== 'apply_account_template')
      continue
    if (field === 'excelFailureThreshold' && (action === 'disable_scheduling' || action === 'remove_groups'))
      next.failureThreshold = patch[field]
    else
      Object.assign(next, { [field]: Array.isArray(patch[field]) ? [...patch[field]] : patch[field] })
  }
  if (Object.hasOwn(patch, 'detectionMode') && mode === 'state_probe') {
    next.repetitions = 1
    next.reasoningEffort = null
  }
  if (action !== 'apply_account_template')
    delete next.failureTemplate
  if (action === 'apply_account_template' && !next.failureTemplate)
    throw new Error('请选择异常处置账号模板')
  if (Object.hasOwn(patch, 'recoveryAction')) {
    if (patch.recoveryAction == null)
      throw new Error('请选择后续恢复执行动作')
    next.recoveryTemplate = patch.recoveryTemplate
    next.autoRestore = false
  }
  return normalizeRecovery(next)
}

export interface QualityBatchResult {
  id: string
  success: boolean
  message: string
}

export async function saveQualityBatch(
  ids: readonly string[],
  patch: QualityPatch,
  ports: {
    read: () => Promise<QualityRule[]>
    save: (value: { id: string, revision: number, config: QualityRuleConfig }) => Promise<QualityRule>
    stopped: () => boolean
    onResult: (result: QualityBatchResult) => void
  },
): Promise<void> {
  if (!qualityEditableFields.some(field => Object.hasOwn(patch, field)))
    throw new Error('请先勾选要修改的字段')
  const current = new Map((await ports.read()).map(rule => [rule.id, rule]))
  for (const id of new Set(ids)) {
    if (ports.stopped())
      break
    const rule = current.get(id)
    if (!rule) {
      ports.onResult({ id, success: false, message: '规则已删除，请检查选择' })
      continue
    }
    try {
      const config = applyQualityPatch(rule.config, patch)
      const changed = JSON.stringify(config) !== JSON.stringify(rule.config)
      if (changed)
        await ports.save({ id, revision: rule.revision, config })
      ports.onResult({ id, success: true, message: changed ? '已保存' : '无需修改' })
    }
    catch (cause) {
      ports.onResult({ id, success: false, message: cause instanceof Error ? cause.message : '保存失败，请重试' })
    }
  }
}
