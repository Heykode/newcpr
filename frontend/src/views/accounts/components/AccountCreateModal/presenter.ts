import type { AccountRow } from '../../constants'
import type { AccountCreateForm, AccountCreateProvider } from './model'
import { formatProviderLabel, isSupportedProvider } from '@/utils/providers'

interface AccountCreatePresentationInput {
  form: AccountCreateForm
  account: AccountRow | null
  saving: boolean
  oauthLoading: boolean
  reauthorizing: boolean
}

const modeOptions = {
  antigravity: [{ label: 'OAuth', value: 'oauth' }, { label: 'RT', value: 'refresh_token' }, { label: '账号文件', value: 'json' }],
  openai: [
    { label: 'OAuth', value: 'oauth' },
    { label: 'SIWC', value: 'siwc' },
    { label: 'AT', value: 'access_token' },
    { label: 'RT', value: 'refresh_token' },
    { label: '账号文件', value: 'json' },
    { label: '2FA', value: 'two_fa' },
  ],
  xai: [
    { label: 'OAuth', value: 'oauth' },
    { label: '账号文件', value: 'json' },
  ],
} satisfies Record<Exclude<AccountCreateProvider, 'batch'>, Array<{ label: string, value: string }>>

export function resolveAccountCreatePresentation(input: AccountCreatePresentationInput) {
  const { form } = input
  const provider = isAccountCreateProvider(form.provider) ? form.provider : undefined
  const configuring = !input.reauthorizing && form.step === 'settings'
  const oauthAuthUrl = form.oauthAuthUrl || ''

  return {
    configuring,
    isXai: provider === 'xai',
    isAntigravity: provider === 'antigravity',
    providerLabel: formatProviderLabel(provider),
    isBatch: provider === 'batch',
    modeOptions: resolveModeOptions(provider),
    modal: resolveModal(input, provider, configuring),
    oauth: resolveOAuth(provider, oauthAuthUrl, form.mode === 'siwc'),
    importInput: resolveImportInput(form, provider),
    canSubmit: canSubmit(input, provider, oauthAuthUrl),
    submitLabel: resolveSubmitLabel(input),
  }
}

function resolveModeOptions(provider: AccountCreateProvider | undefined) {
  if (isSupportedProvider(provider))
    return modeOptions[provider]
  return []
}

function resolveModal(
  input: AccountCreatePresentationInput,
  provider: AccountCreateProvider | undefined,
  configuring: boolean,
) {
  if (configuring) {
    return {
      title: '账号设置',
      description: '设置将应用于本次导入的账号',
      tone: 'neutral' as const,
      size: 'md' as const,
    }
  }

  if (input.reauthorizing) {
    const providerName = formatProviderLabel(provider)
    return {
      title: '重新授权账号',
      description: `${input.account?.email || input.account?.name || providerName} · 完成授权后更新账号凭据`,
      tone: 'info' as const,
      size: 'md' as const,
    }
  }

  let description = '粘贴或上传包含 OAuth Token 的 JSON，匹配已有账号时更新凭据'
  if (provider === 'batch')
    description = '粘贴或上传 CPR 账号包，一次导入多个平台账号'
  else if (provider === 'antigravity')
    description = input.form.mode === 'oauth' ? '通过 Google 浏览器授权导入 Antigravity 账号' : input.form.mode === 'refresh_token' ? '逐行粘贴 Google Refresh Token，导入时验证账号身份和授权范围' : '粘贴或上传 Antigravity OAuth 账号文件'
  else if (provider === 'xai' && input.form.mode === 'oauth')
    description = '通过浏览器授权导入 xAI 账号'
  else if (provider === 'xai')
    description = '粘贴或上传 xAI 账号文件，匹配已有账号时更新凭据'
  else if (input.form.mode === 'siwc')
    description = 'Sign in with ChatGPT'
  else if (input.form.mode === 'oauth')
    description = '通过浏览器授权导入 OpenAI 账号'
  else if (input.form.mode === 'access_token')
    description = '逐行粘贴 Access Token；未包含 Refresh Token 时无法自动续期'
  else if (input.form.mode === 'refresh_token')
    description = '逐行粘贴 Refresh Token，导入时将自动换取 Access Token'
  else if (input.form.mode === 'two_fa')
    description = '登录验证成功后自动入池，同时保存失效重登资料；已有账号仅更新凭据'

  return {
    title: '导入账号',
    description,
    tone: 'info' as const,
    size: 'md' as const,
  }
}

function resolveOAuth(provider: AccountCreateProvider | undefined, authUrl: string, siwc: boolean) {
  if (siwc)
    return { authUrl, callbackLabel: '回调地址', callbackPlaceholder: 'http://127.0.0.1:1455/auth/callback?code=...&state=...&client_id=...' }
  if (provider === 'antigravity')
    return { authUrl, callbackLabel: '完整回调地址', callbackPlaceholder: 'http://localhost:8085/auth/callback?code=...&state=...' }
  if (provider === 'xai') {
    return {
      authUrl,
      callbackLabel: '回调地址或授权码',
      callbackPlaceholder: '回调地址、?code=...&state=... 或授权码',
    }
  }

  return {
    authUrl,
    callbackLabel: '回调地址',
    callbackPlaceholder: 'http://localhost:1455/auth/callback?code=...&state=...',
  }
}

function resolveImportInput(
  form: AccountCreateForm,
  provider: AccountCreateProvider | undefined,
) {
  if (form.mode === 'two_fa') {
    return { label: '2FA 账号', placeholder: '每行一条：邮箱----密码----TOTP密钥', uploadable: false }
  }
  if (form.mode === 'access_token') {
    return {
      label: 'Access Token',
      placeholder: '每行粘贴一个 Access Token',
      uploadable: false,
    }
  }
  if (form.mode === 'refresh_token') {
    return {
      label: 'Refresh Token',
      placeholder: '每行粘贴一个 Refresh Token',
      uploadable: false,
    }
  }
  if (provider === 'batch') {
    return {
      label: '批量账号文件',
      placeholder: '粘贴 CPR 多平台导出文件内容',
      uploadable: true,
    }
  }
  if (provider === 'xai' || provider === 'antigravity') {
    return {
      label: '账号文件',
      placeholder: `粘贴包含 ${formatProviderLabel(provider)} OAuth 凭据的 JSON 内容`,
      uploadable: true,
    }
  }
  return {
    label: '账号文件',
    placeholder: '粘贴包含 accessToken 或 refreshToken（可含 idToken）的 JSON 内容',
    uploadable: true,
  }
}

function resolveSubmitLabel(
  input: AccountCreatePresentationInput,
) {
  if (input.reauthorizing)
    return '完成重新授权'
  if (input.form.mode === 'oauth' || input.form.mode === 'siwc')
    return '完成导入'
  if (input.form.mode === 'two_fa')
    return '登录并导入'
  return '创建导入任务'
}

function canSubmit(
  input: AccountCreatePresentationInput,
  provider: AccountCreateProvider | undefined,
  oauthAuthUrl: string,
) {
  if (!provider || input.saving || input.oauthLoading)
    return false
  if (input.form.mode !== 'oauth' && input.form.mode !== 'siwc')
    return input.form.importTexts[input.form.mode].trim().length > 0
  return Boolean(
    input.form.oauthFlowId
    && oauthAuthUrl
    && input.form.oauthCallback.trim(),
  )
}

function isAccountCreateProvider(value: string): value is AccountCreateProvider {
  return isSupportedProvider(value) || value === 'batch'
}
