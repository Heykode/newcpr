import type { AccountModelAccess } from '@/api'
import type { AccountTemplate } from '@/api/modules/account-templates'
import type { QualityRuleTemplate } from '@/api/modules/quality-ops'
import type { AccountEgressDraft, AccountEgressPatch } from '@/utils/account-egress'
import type { RequestProxySource } from '@/utils/request-proxy-source'
import { accountEgressPatch, sameAccountEgress } from '@/utils/account-egress'
import { normalizeAccountName } from '@/utils/account-name'
import { accountModelAccessError } from '../../utils/modelAccess'
import { purchaseCostPatch } from '../../utils/purchaseCost'
import { parseAccountSchedulingForm, parseTemplateSchedulingForm } from '../../utils/schedulingForm'

export type AccountCreateProvider = 'batch' | 'openai' | 'xai' | 'antigravity'
export type AccountImportMode = 'oauth' | 'access_token' | 'refresh_token' | 'json' | 'two_fa'
export type AccountImportInputMode = Exclude<AccountImportMode, 'oauth'>

export interface AccountCreateForm {
  googleProfile?: { id: string, email: string }
  platformIcon?: string
  importTemplate: AccountTemplate | null
  qualityTemplate: Pick<QualityRuleTemplate, 'id' | 'revision' | 'name'> | null
  templateEgress?: { draft: AccountEgressDraft, patch: AccountEgressPatch }
  purchaseAmount: string
  salePrice: string
  purchaseCycleStart: string
  customName: string
  provider: AccountCreateProvider | ''
  enabled: boolean
  requestProxySource: RequestProxySource
  concurrencyLimit: string
  rpmLimit: string
  weight: string
  modelAccess?: AccountModelAccess
  groupIds: string[]
  step: 'settings' | 'import'
  mode: AccountImportMode
  importTexts: Record<AccountImportInputMode, string>
  replaceExisting2fa: boolean
  oauthFlowId: string
  oauthAuthUrl: string
  oauthCallback: string
  proxyMode: string
  proxyId: string
  outboundEdited: boolean
  credentialProxyId?: string | null
  egressMode: string
}

export function emptyAccountCreateForm(): AccountCreateForm {
  return {
    importTemplate: null,
    qualityTemplate: null,
    purchaseAmount: '',
    salePrice: '',
    purchaseCycleStart: '',
    customName: '',
    provider: '',
    enabled: true,
    requestProxySource: 'account',
    concurrencyLimit: '',
    rpmLimit: '',
    weight: '1',
    groupIds: [],
    step: 'settings',
    mode: 'oauth',
    importTexts: { access_token: '', refresh_token: '', json: '', two_fa: '' },
    replaceExisting2fa: false,
    oauthFlowId: '',
    oauthAuthUrl: '',
    oauthCallback: '',
    proxyMode: 'direct',
    proxyId: '',
    outboundEdited: false,
    egressMode: 'fixed_ipv6_reuse',
  }
}

export function accountProxyError(form: AccountCreateForm): string | undefined {
  try {
    accountCreateEgress(form, form.provider === 'openai' || form.provider === 'batch')
    return undefined
  }
  catch (error) {
    return error instanceof Error ? error.message : '请选择出站隧道'
  }
}

export function accountCreateEgress(form: AccountCreateForm, openai: boolean) {
  const snapshot = form.templateEgress
  if (snapshot && sameAccountEgress(form, snapshot.draft)) {
    const patch = snapshot.patch
    if (!openai && ((patch.requestProxySource && patch.requestProxySource !== 'account') || (patch.egressMode && patch.egressMode !== 'unchanged')))
      throw new Error('当前账号平台仅支持部署默认出口或指定代理')
    return { ...patch, ...(!openai ? { requestProxySource: undefined, egressMode: undefined } : {}) }
  }
  return accountEgressPatch(form, openai)
}

export function accountImportScheduling(form: AccountCreateForm) {
  const parse = form.importTemplate ? parseTemplateSchedulingForm : parseAccountSchedulingForm
  return parse(form.concurrencyLimit, form.weight, form.rpmLimit)
}

export function accountImportSettings(
  form: AccountCreateForm,
  provider = form.provider,
  options: { defaultExitForNewOnly?: boolean } = {},
) {
  const modelError = accountModelAccessError(form.modelAccess)
  if (modelError)
    throw new Error(modelError)
  const customName = normalizeAccountName(form.customName)
  const scheduling = accountImportScheduling(form)
  if (!scheduling.valid)
    throw new Error(scheduling.message)
  const defaultExitForNewOnly = options.defaultExitForNewOnly === true
    && form.proxyMode === 'direct'
    && !form.outboundEdited
    && !form.importTemplate
    && !form.templateEgress
  const { requestProxySource, egressMode, outboundProxyId }: AccountEgressPatch = defaultExitForNewOnly
    ? {}
    : accountCreateEgress(form, provider === 'openai')
  const amount = form.purchaseAmount.trim() || undefined
  const salePrice = form.salePrice.trim() || undefined
  return {
    ...(defaultExitForNewOnly && provider === 'openai' ? { defaultExitForNewOnly: true } : {}),
    ...(outboundProxyId === '' ? { clearOutboundProxy: true } : {}),
    ...(amount || salePrice ? { purchaseCost: purchaseCostPatch(amount, form.purchaseCycleStart, salePrice) } : {}),
    ...(form.platformIcon === undefined ? {} : { platformIcon: form.platformIcon }),
    ...(customName ? { customName } : {}),
    ...(provider === 'openai' && form.credentialProxyId !== undefined ? { credentialProxyId: form.credentialProxyId } : {}),
    enabled: form.enabled,
    ...(requestProxySource === undefined ? {} : { requestProxySource }),
    ...(egressMode === undefined ? {} : { egressMode }),
    ...scheduling.values,
    ...(form.importTemplate && (scheduling.values.concurrencyLimit === null || scheduling.values.weight === null || scheduling.values.rpmLimit === null)
      ? { preserveBlankScheduling: true }
      : {}),
    groupIds: [...new Set(form.groupIds)],
    ...(form.modelAccess ? { modelAccess: { ...form.modelAccess, models: [...form.modelAccess.models] } } : {}),
  }
}

export function accountImportTemplate(form: AccountCreateForm, provider: string) {
  const template = form.importTemplate
  if (!template)
    return undefined
  if (provider !== 'openai' && template.config.turnStateInjectionEnabled === true)
    throw new Error('所选模板的 State 设置仅支持 OpenAI 账号')
  return { id: template.id, revision: template.revision }
}

export function accountImportQualityTemplate(form: AccountCreateForm) {
  const template = form.qualityTemplate
  return template ? { id: template.id, revision: template.revision } : undefined
}
