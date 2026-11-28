import type { ApiKeyFormValue } from '../composables/useApiKeyMutations'
import { t } from '@/i18n'
import { isOrderedRange, toValidity } from './validity'

export function apiKeyFormErrors(form: ApiKeyFormValue) {
  const errors: Partial<Record<keyof ApiKeyFormValue, string>> = {}
  if (form.startsAt || form.expiresAt) {
    const { startsAt, expiresAt } = toValidity(form)
    if (!startsAt)
      errors.startsAt = t('keys.validity.selectStart')
    if (!expiresAt)
      errors.expiresAt = t('keys.validity.selectEnd')
    else if (startsAt && !isOrderedRange(startsAt, expiresAt))
      errors.expiresAt = t('keys.validity.invalidRange')
  }
  if (form.peerSharing?.enabled && !form.groupIds.length)
    errors.groupIds = '启用账号池共享时必须选择至少一个分组'
  if (form.peerSharing?.sharePlans && !form.peerSharing.sharePool)
    errors.peerSharing = '共享套餐信息需要同时共享账号池信息'
  if (form.installationSeed && !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(form.installationSeed))
    errors.installationSeed = '安装种子 必须是带连字符的 UUID'
  if (!form.name.trim())
    errors.name = '请输入 API Key 名称'
  for (const [key, label] of [['dailyLimitUsd', '日限额'], ['weeklyLimitUsd', '周限额']] as const) {
    const value = form[key].trim()
    if (value && !/^\d{1,10}(?:\.\d{1,10})?$/.test(value))
      errors[key] = `${label}必须是非负金额，最多 10 位小数`
  }
  for (const [key, label] of [['maxConcurrency', '最大并发'], ['requestsPerMinute', '每分钟请求数']] as const) {
    const value = Number(form[key])
    if (!Number.isSafeInteger(value) || value < 0)
      errors[key] = `${label}必须是非负整数`
  }
  return errors
}
