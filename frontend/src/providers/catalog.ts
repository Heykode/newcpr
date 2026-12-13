import type { Component } from 'vue'
import { Bot, Fingerprint, Key, Link as LinkIcon, Plug } from '@lucide/vue'
import { t } from '@/i18n'
import { formatProviderLabel } from '@/utils/providers'

import { platformIcon } from './platformIcons'

const providers = {
  openai: { label: 'OpenAI', icon: 'OpenAI' },
  antigravity: { label: 'Antigravity', icon: 'Antigravity' },
  xai: { label: 'xAI', icon: 'XAI' },
} as const

export const PROVIDER_IDS = Object.keys(providers) as BuiltinProvider[]

export type BuiltinProvider = keyof typeof providers

export function isBuiltinProvider(value: unknown): value is BuiltinProvider {
  return typeof value === 'string' && Object.hasOwn(providers, value)
}

export { formatProviderLabel } from '@/utils/providers'

export function providerIconName(value: string) {
  const id = value.trim().toLowerCase()
  return isBuiltinProvider(id)
    ? providers[id].icon
    : undefined
}

export function providerIcon(value: string): Component {
  const name = providerIconName(value)
  return (name && platformIcon(name)) || Plug
}

export function accountPlatform(identity: { provider?: string | null, platformIcon?: string | null }) {
  const { provider, platformIcon: name } = identity
  const icon = name && platformIcon(name)
  if (icon)
    return { icon, label: name }
  return {
    icon: provider?.trim()
      ? providerIcon(provider)
      : undefined,
    label: formatProviderLabel(provider, t('common.providers.unknown')),
  }
}

export function formatAuthenticationLabel(value?: string | null) {
  const normalized = value?.trim()
  switch (normalized?.toLowerCase()) {
    case 'siwc': return 'SIWC'
    case 'oauth': return 'OAuth'
    case 'api_key': return t('common.fields.apiKey')
    default: return normalized
      ? t('common.providers.customAuth', { normalized })
      : t('common.providers.unknownAuth')
  }
}

export function authenticationIcon(value?: string | null): Component | undefined {
  switch (value?.trim().toLowerCase()) {
    case 'siwc': return Bot
    case 'oauth': return LinkIcon
    case 'api_key': return Key
    case undefined:
    case '': return undefined
    default: return Fingerprint
  }
}
