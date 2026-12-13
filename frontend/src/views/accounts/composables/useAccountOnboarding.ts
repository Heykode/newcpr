import type { AccountImportTask, getAccounts } from '@/api'

import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import {
  completeAccountOAuth,
  createAccountImportTask,
  startAccountOAuth,
} from '@/api'
import { applyQualityTemplate } from '@/api/modules/quality-ops'
import { enrollRelogin } from '@/api/modules/relogin'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { t } from '@/i18n'
import { errorMessage } from '@/utils/async'
import { isRecord } from '@/utils/object'
import { formatProviderLabel, isSupportedProvider } from '@/utils/providers'
import { accountCreateEgress, accountImportQualityTemplate, accountImportSettings, accountImportTemplate, accountProxyError, emptyAccountCreateForm } from '../components/AccountCreateModal/model'
import { accountImportBatches, splitAccountDocuments } from './account-import-batches'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]
type ImportProvider = 'openai' | 'xai' | 'antigravity'

interface MixedImportDocument {
  provider: ImportProvider
  document: Record<string, unknown>
}

type OpenAiTokenImportMode = 'access_token' | 'refresh_token'

const MAX_TOKEN_IMPORT_COUNT = 200

export function useAccountOnboarding(options: {
  reload: () => Promise<unknown>
  onImportTaskCreated: (task: AccountImportTask) => void
}) {
  const createModalOpen = shallowRef(false)
  const enrollmentIds = shallowRef<string[]>([])
  const reauthorizingAccount = shallowRef<AccountRow | null>(null)
  const creatingAccountAction = useAsyncAction()
  const authorizingOAuthAction = useAsyncAction()
  const creatingAccount = creatingAccountAction.loading
  const authorizingOAuth = authorizingOAuthAction.loading
  const createForm = ref(emptyAccountCreateForm())
  let submissionIds: string[] = []
  let submittedBatches = 0
  let oauthExpiryTimer: ReturnType<typeof setTimeout> | undefined
  let oauthGeneration = 0
  let oauthController: AbortController | undefined
  let oauthContext: {
    provider: ImportProvider
    siwc: boolean
    reauthorizing: boolean
    settings: ReturnType<typeof accountImportSettings> | undefined
    qualityTemplate: ReturnType<typeof accountImportQualityTemplate>
  } | undefined
  function clearOAuthExpiry() {
    clearTimeout(oauthExpiryTimer)
    oauthExpiryTimer = undefined
  }
  function invalidateOAuth() {
    oauthGeneration++
    oauthController?.abort()
    oauthController = undefined
    oauthContext = undefined
    clearOAuthExpiry()
    createForm.value.oauthFlowId = ''
    createForm.value.oauthAuthUrl = ''
    createForm.value.oauthCallback = ''
  }
  onScopeDispose(invalidateOAuth)
  watch(createModalOpen, invalidateOAuth, { flush: 'sync' })
  watch([createModalOpen, () => createForm.value.oauthFlowId], clearOAuthExpiry, { flush: 'sync' })
  // Modal-local credential material; never persist or log this comparison key.
  let submissionKey: string | undefined

  function clearSubmission() {
    submissionIds = []
    submittedBatches = 0
    submissionKey = undefined
  }

  onScopeDispose(clearSubmission)

  const showCreateModal = computed({
    get: () => createModalOpen.value,
    set: (value: boolean) => {
      createModalOpen.value = value
      if (!value)
        clearSubmission()
    },
  })

  function clearCreate() {
    if (showCreateModal.value)
      return
    clearSubmission()
    reauthorizingAccount.value = null
    createForm.value = emptyAccountCreateForm()
  }

  async function handleCreate() {
    if (createForm.value.mode === 'oauth' || createForm.value.mode === 'siwc') {
      await completeOAuth()
      return
    }
    if (creatingAccount.value)
      return

    await creatingAccountAction.run(
      async () => {
        const proxyError = accountProxyError(createForm.value)
        if (proxyError)
          throw new Error(proxyError)
        const mode = createForm.value.mode
        if (mode === 'oauth' || mode === 'siwc')
          throw new Error('请选择凭据导入方式')
        if (mode === 'two_fa') {
          if (createForm.value.provider !== 'openai' || reauthorizingAccount.value)
            throw new Error('2FA 导入仅支持新增 OpenAI 账号')
          const result = await enrollRelogin({
            text: createForm.value.importTexts.two_fa,
            replaceExisting: createForm.value.replaceExisting2fa,
            settings: accountImportSettings(createForm.value, 'openai'),
            outboundProxyId: createForm.value.proxyMode === 'proxy' ? createForm.value.proxyId.trim() : undefined,
            qualityTemplate: accountImportQualityTemplate(createForm.value),
          })
          enrollmentIds.value = [...new Set([...enrollmentIds.value, ...result.ids])]
          showCreateModal.value = false
          toast.success('2FA 登录入池任务已创建')
          return
        }
        const documents = createForm.value.provider === 'batch'
          ? parseMixedImportDocuments(parseImportJson(createForm.value.importTexts.json))
          : accountImportDocuments(requireImportProvider(createForm.value.provider), mode, createForm.value.importTexts[mode])
        const entries = documents.flatMap(splitAccountDocuments)
        const items = entries.map(entry => ({
          provider: entry.provider,
          data: entry.document,
          ...(createForm.value.importTemplate ? { template: accountImportTemplate(createForm.value, entry.provider), templateSettingsOverride: true } : {}),
          ...(createForm.value.qualityTemplate ? { qualityTemplate: accountImportQualityTemplate(createForm.value) } : {}),
          settings: accountImportSettings(createForm.value, entry.provider),
          outboundProxyId: accountCreateEgress(createForm.value, entry.provider === 'openai').outboundProxyId || undefined,
        }))
        const encoded = JSON.stringify(items, (_key, value: unknown) => isRecord(value)
          ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
          : value)
        const batches = accountImportBatches<typeof items[number]>(JSON.parse(encoded))
        if (submissionKey !== encoded) {
          submissionIds = batches.map(() => generateSubmissionId())
          submittedBatches = 0
          submissionKey = encoded
        }
        // Preserve IDs and successful progress if a later submission needs retrying.
        const batchIds = submissionIds
        let lastTask: AccountImportTask | undefined
        for (let index = submittedBatches; index < batches.length; index++) {
          const task = await createAccountImportTask({ submissionId: batchIds[index]!, items: batches[index]! })
          if (submissionKey === encoded)
            submittedBatches = index + 1
          lastTask = task
        }
        showCreateModal.value = false
        if (lastTask)
          options.onImportTaskCreated(lastTask)
        toast.success('导入任务已创建')
      },
    )
  }

  async function handleAuthorizeOAuth() {
    if (authorizingOAuth.value || creatingAccount.value)
      return

    await authorizingOAuthAction.run(
      async () => {
        const input = newAccountInput()
        const siwc = createForm.value.mode === 'siwc'
        const agentName = createForm.value.agentName
        if (siwc && !reauthorizingAccount.value && (!agentName?.trim() || new TextEncoder().encode(agentName).length > 512 || /\p{Cc}/u.test(agentName)))
          throw new Error(t('accounts.onboarding.siwcAgentNameInvalid'))
        const account = reauthorizingAccount.value
        const proxyError = accountProxyError(createForm.value)
        if (!account && proxyError)
          throw new Error(proxyError)
        invalidateOAuth()
        const generation = oauthGeneration
        const controller = new AbortController()
        oauthController = controller
        const context = {
          provider: requireImportProvider(input.provider),
          siwc,
          reauthorizing: !!account,
          settings: account ? undefined : accountImportSettings(createForm.value),
          qualityTemplate: account ? undefined : accountImportQualityTemplate(createForm.value),
        }
        let result
        try {
          result = await startAccountOAuth({
            ...(siwc && !account ? { authenticationKind: 'siwc' as const, agentName: agentName.trim() } : {}),
            ...(!account && input.provider === 'openai' && createForm.value.credentialProxyId !== undefined ? { credentialProxyId: createForm.value.credentialProxyId } : {}),
            ...input,
            outboundProxyId: !account && createForm.value.proxyMode === 'proxy' ? createForm.value.proxyId.trim() : undefined,
            ...(account
              ? {
                  accountId: account.id,
                }
              : {}),
          }, { signal: controller.signal })
        }
        catch (cause) {
          if (controller.signal.aborted)
            return
          throw cause
        }
        if (generation !== oauthGeneration || controller.signal.aborted)
          return
        const expiresAt = Date.parse(result.expiresAt)
        if (!Number.isFinite(expiresAt)) {
          invalidateOAuth()
          throw new Error('授权链接有效期无效，请重新生成')
        }
        oauthContext = context
        createForm.value = {
          ...createForm.value,
          oauthFlowId: result.flowId,
          oauthAuthUrl: result.authorizationUrl,
          oauthCallback: '',
        }
        toast.success('授权链接已生成')
        oauthExpiryTimer = setTimeout(() => {
          if (createModalOpen.value && createForm.value.oauthFlowId === result.flowId && !creatingAccount.value)
            toast.warning('授权链接已过期，请重新生成')
        }, Math.max(0, Math.min(expiresAt - Date.now(), 2_147_483_647)))
      },
    )
  }

  async function completeOAuth() {
    if (creatingAccount.value || authorizingOAuth.value)
      return

    await creatingAccountAction.run(
      async () => {
        const context = oauthContext
        const controller = oauthController
        const generation = oauthGeneration
        if (!createForm.value.oauthFlowId || !context || !controller)
          throw new Error('请先生成授权链接')

        const callbackUrl = createForm.value.oauthCallback.trim()
        if (!callbackUrl) {
          throw new Error(createForm.value.provider === 'xai'
            ? '请粘贴 OAuth 回调地址、含 code 和 state 的查询字符串或授权码'
            : '请粘贴 OAuth 回调地址')
        }
        let result
        try {
          result = await completeAccountOAuth({
            provider: context.provider,
            flowId: createForm.value.oauthFlowId,
            callbackUrl,
            settings: context.settings,
          }, { signal: controller.signal })
        }
        catch (cause) {
          if (controller.signal.aborted)
            return
          throw cause
        }
        if (generation !== oauthGeneration || controller.signal.aborted)
          return
        clearOAuthExpiry()
        let templateWarning = ''
        if (!context.reauthorizing && context.qualityTemplate) {
          try {
            const template = context.qualityTemplate
            const applied = await applyQualityTemplate({
              id: template.id,
              revision: template.revision,
              targets: [{ accountId: result.accountId, ruleId: null, revision: null }],
            })
            if (!applied[0]?.success)
              templateWarning = '账号已添加，但监测模板未应用'
          }
          catch (cause) {
            templateWarning = `账号已添加，但监测模板未应用：${errorMessage(cause)}`
          }
        }
        if (generation !== oauthGeneration || controller.signal.aborted)
          return
        await finishCreate(
          context.reauthorizing
            ? t('accounts.onboarding.reauthorized')
            : `${formatProviderLabel(context.provider)} ${context.siwc ? 'SIWC' : 'OAuth'} ${t('accounts.onboarding.accountAdded')}`,
          templateWarning,
        )
      },
    )
  }

  function openCreateAccount() {
    clearSubmission()
    reauthorizingAccount.value = null
    createForm.value = emptyAccountCreateForm()
    showCreateModal.value = true
  }

  function openGoogleProfileAccount(profile: { id: string, email: string }) {
    openCreateAccount()
    createForm.value.provider = 'antigravity'
    createForm.value.googleProfile = { id: profile.id, email: profile.email }
  }

  function openReauthorizeAccount(account: AccountRow) {
    if (!isSupportedProvider(account.provider) || !account.capabilities?.reauthorize)
      return
    clearSubmission()
    reauthorizingAccount.value = account
    createForm.value = {
      ...emptyAccountCreateForm(),
      provider: account.provider,
      step: 'import',
      mode: account.authenticationKind === 'siwc' ? 'siwc' : 'oauth',
    }
    showCreateModal.value = true
    void handleAuthorizeOAuth()
  }

  function newAccountInput() {
    const account = reauthorizingAccount.value
    return {
      provider: createForm.value.provider,
      name: account?.name ?? (createForm.value.provider === 'openai' ? '' : `${createForm.value.provider} OAuth`),
    }
  }

  async function finishCreate(message: string, warning = '') {
    showCreateModal.value = false
    await options.reload()
    if (warning)
      toast.warning(warning)
    else
      toast.success(message)
  }

  watch(
    () => createForm.value.provider,
    (provider, previousProvider) => {
      createForm.value = {
        ...createForm.value,
        googleProfile: provider === 'antigravity' ? createForm.value.googleProfile : undefined,
        proxyMode: provider === 'openai' && !previousProvider && createForm.value.proxyMode === 'direct'
          ? 'inherit'
          : provider !== 'openai' && !['direct', 'proxy'].includes(createForm.value.proxyMode)
            ? 'direct'
            : createForm.value.proxyMode,
        mode: provider === 'batch' ? 'json' : reauthorizingAccount.value?.authenticationKind === 'siwc' ? 'siwc' : 'oauth',
        agentName: '',
        importTexts: { access_token: '', refresh_token: '', json: '', two_fa: '' },
        replaceExisting2fa: false,
        oauthFlowId: '',
        oauthAuthUrl: '',
        oauthCallback: '',
      }
    },
    { flush: 'sync' },
  )

  watch(
    [
      () => createForm.value.proxyMode,
      () => createForm.value.proxyMode === 'proxy' ? createForm.value.proxyId.trim() : '',
      () => createForm.value.credentialProxyId ?? null,
      () => createForm.value.provider,
      () => createForm.value.mode,
      () => createForm.value.agentName,
      () => createForm.value.step,
    ],
    invalidateOAuth,
    { flush: 'sync' },
  )

  return {
    enrollmentIds,
    showCreateModal,
    clearCreate,
    reauthorizingAccount,
    creatingAccount,
    authorizingOAuth,
    createForm,
    handleCreate,
    handleAuthorizeOAuth,
    openCreateAccount,
    openGoogleProfileAccount,
    openReauthorizeAccount,
  }
}

function parseImportJson(value: string) {
  try {
    return JSON.parse(value)
  }
  catch {
    throw new Error('JSON 格式不正确')
  }
}

function requireImportProvider(value: string): ImportProvider {
  if (isSupportedProvider(value))
    return value
  throw new Error('请选择要导入的账号平台')
}

function accountImportDocuments(
  provider: ImportProvider,
  mode: string,
  value: string,
): MixedImportDocument[] {
  if (provider === 'antigravity' && mode === 'refresh_token') {
    return parseOpenAiTokenImport(value, mode).map(document => ({
      provider,
      document: { provider, version: 1, ...document },
    }))
  }
  if (provider === 'openai' && isOpenAiTokenImportMode(mode)) {
    return parseOpenAiTokenImport(value, mode).map(document => ({ provider, document }))
  }
  return providerImportDocuments(parseImportJson(value), provider)
}

function parseOpenAiTokenImport(value: string, mode: OpenAiTokenImportMode) {
  const tokens = value
    .split(/\r?\n/)
    .map(token => token.trim())
    .filter(Boolean)
  const label = mode === 'access_token' ? 'Access Token' : 'Refresh Token'

  if (tokens.length === 0)
    throw new Error(`请至少粘贴一个 ${label}`)
  if (tokens.length > MAX_TOKEN_IMPORT_COUNT)
    throw new Error(`单次最多导入 ${MAX_TOKEN_IMPORT_COUNT} 个 ${label}`)

  const credentialKey = mode === 'access_token' ? 'accessToken' : 'refreshToken'
  return tokens.map(token => ({ accounts: [{ [credentialKey]: token }] }))
}

function generateSubmissionId() {
  // 与额度重置一致，兼容普通 HTTP 管理端没有 randomUUID 的情况。
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 0x0F) | 0x40
  bytes[8] = (bytes[8] & 0x3F) | 0x80
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

function isOpenAiTokenImportMode(value: string): value is OpenAiTokenImportMode {
  return value === 'access_token' || value === 'refresh_token'
}

function providerImportDocuments(value: unknown, provider: ImportProvider): MixedImportDocument[] {
  if (isRecord(value) && Array.isArray(value.documents)) {
    const documents = parseMixedImportDocuments(value)
      .filter(entry => entry.provider === provider)
    if (documents.length === 0) {
      const label = formatProviderLabel(provider)
      throw new Error(`批量导入文件不包含 ${label} 账号文档`)
    }
    return documents
  }
  if (!isRecord(value))
    throw new Error('导入文件必须是 JSON object')
  return [{ provider, document: value }]
}

function parseMixedImportDocuments(value: unknown): MixedImportDocument[] {
  if (!isRecord(value) || !Array.isArray(value.documents))
    throw new Error('批量导入文件必须是 CPR 多平台导出文件')

  if (value.version !== undefined && value.version !== 1)
    throw new Error('不支持的 CPR 账号文件版本')
  const documents: MixedImportDocument[] = []
  for (const entry of value.documents) {
    if (!isRecord(entry))
      throw new Error('批量导入文件包含无效的 Provider 文档')
    const provider = entry.provider
    if (!isSupportedProvider(provider))
      throw new Error('批量导入文件包含无效的 Provider 文档')
    if (value.version === 1 && Array.isArray(entry.accounts)) {
      if ('document' in entry || entry.accounts.length === 0 || !entry.accounts.every(item =>
        isRecord(item) && typeof item.authenticationKind === 'string'
        && isRecord(item.credentials) && item.credentials.schemaVersion === 2)) {
        throw new Error('账号文件包含无效的凭据或版本')
      }
      documents.push({ provider, document: { accounts: entry.accounts } })
      continue
    }
    if ('accounts' in entry || !isRecord(entry.document))
      throw new Error('批量导入文件包含无效的 Provider 文档')
    documents.push({ provider, document: entry.document })
  }

  if (documents.length === 0)
    throw new Error('批量文件没有可导入的账号文档')
  return documents
}
