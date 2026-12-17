<script setup lang="ts">
import { GoogleAntigravity, Openai, Xai } from '@boxicons/vue'
import { Box, CheckCircle2, Monitor, RefreshCw, ShieldCheck, Terminal, TriangleAlert } from '@lucide/vue'
import { computed, shallowRef, watch } from 'vue'
import BaseCard from '@/components/base/BaseCard.vue'

import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import TextDetail from '@/components/TextDetail.vue'
import { t } from '@/i18n'
import { formatDateTime } from '@/utils/date'
import { formatProviderLabel } from '@/utils/providers'

interface WireProfile {
  provider: string
  product: string
  version: string
  build?: string | null
  target: {
    osType: string
    osVersion: string
    arch: string
    terminal: string
  }
  userAgent: string
  attributes: Array<{ key?: string, label: string, value: string }>
  verifiedAt?: string | null
  release?: {
    status?: 'unchecked' | 'aligned' | 'review_required' | 'check_failed'
    checkedAt?: string | null
    latestVersion?: string | null
    latestBuild?: string | null
    error?: string | null
  } | null
}

const props = defineProps<{
  profiles: WireProfile[]
}>()

const activeProvider = shallowRef('')

const providerOptions = computed(() =>
  props.profiles.map(profile => ({
    label: providerLabel(profile.provider),
    value: profile.provider,
    icon: profile.provider === 'openai' ? Openai : profile.provider === 'xai' ? Xai : profile.provider === 'antigravity' ? GoogleAntigravity : undefined,
  })),
)

const profile = computed(
  () => props.profiles.find(item => item.provider === activeProvider.value) ?? props.profiles[0] ?? null,
)
const passthrough = computed(() => profile.value?.attributes.some(item => item.key === 'version_policy' && item.value === 'passthrough'))

const isCustomProfile = computed(() =>
  profile.value?.provider === 'openai'
  && profile.value.attributes.some(item => (item.key === 'version_policy' || (!item.key && item.label === '版本策略')) && item.value === '固定自定义'),
)

const versionParts = computed(() => {
  const version = profile.value?.version ?? ''
  const separator = version.indexOf('-')
  if (separator <= 0 || separator === version.length - 1)
    return { release: version, prerelease: '' }

  return {
    release: version.slice(0, separator),
    prerelease: version.slice(separator + 1),
  }
})

const releaseLabel = computed(() => {
  const release = profile.value?.release
  if (!release?.latestVersion)
    return t('dashboard.clientIdentity.notChecked')
  return release.latestBuild ? `${release.latestVersion} · Build ${release.latestBuild}` : release.latestVersion
})

const releaseStatus = computed(() => {
  const current = profile.value
  if (!current?.release) {
    return {
      label: '当前生效',
      title: '当前 Provider 请求正在使用此运行时画像',
      tone: 'bg-cp-info-container text-cp-info-on-container',
      icon: ShieldCheck,
    }
  }

  const status = current.release.status ?? 'unchecked'
  if (status === 'aligned') {
    return {
      label: t(current.provider === 'antigravity' ? 'dashboard.clientIdentity.versionUpToDate' : 'dashboard.clientIdentity.upToDate'),
      title: t('dashboard.clientIdentity.upToDateDescription'),
      tone: 'bg-cp-success-container text-cp-success-on-container',
      icon: CheckCircle2,
    }
  }
  if (status === 'review_required') {
    return {
      label: t('dashboard.clientIdentity.updateAvailable'),
      title: t('dashboard.clientIdentity.latestRelease', { releaseLabel: releaseLabel.value }),
      tone: 'bg-cp-warning-container text-cp-warning-on-container',
      icon: TriangleAlert,
    }
  }
  if (status === 'check_failed') {
    return {
      label: t('dashboard.clientIdentity.checkFailed'),
      title: current.release.error || t('dashboard.clientIdentity.checkFailedDescription'),
      tone: 'bg-cp-error-container text-cp-error-on-container',
      icon: TriangleAlert,
    }
  }
  return {
    label: t('dashboard.clientIdentity.pending'),
    title: t('dashboard.clientIdentity.pendingDescription'),
    tone: 'bg-cp-cyan-container text-cp-cyan-on-container',
    icon: RefreshCw,
  }
})

const identityStatus = computed(() => isCustomProfile.value
  ? {
      label: '自定义 UA 生效',
      title: '当前使用固定自定义 UA；默认 Desktop 画像更新不会覆盖此设置',
      tone: 'bg-cp-info-container text-cp-info-on-container',
      icon: ShieldCheck,
    }
  : releaseStatus.value)

const defaultReleaseStatus = computed(() => {
  if (!isCustomProfile.value || !profile.value?.release)
    return null
  return {
    ...releaseStatus.value,
    label: `默认画像${releaseStatus.value.label}`,
    title: profile.value.release.status === 'aligned'
      ? '默认 Desktop 画像与官方最新发布一致，不代表自定义 UA 已核验'
      : `默认 Desktop 画像：${releaseStatus.value.title}`,
  }
})

const verifiedLabel = computed(() =>
  profile.value?.verifiedAt ? `画像核验 ${formatDateTime(profile.value.verifiedAt)}` : undefined,
)

const checkedLabel = computed(() => {
  const checkedAt = profile.value?.release?.checkedAt
  return checkedAt ? `${isCustomProfile.value ? '默认画像检查' : '发布检查'} ${formatDateTime(checkedAt)}` : undefined
})

function toPascalCase(value: string) {
  return value
    .split(/[^a-z0-9]+/i)
    .filter(Boolean)
    .map(part => `${part.charAt(0).toUpperCase()}${part.slice(1).toLowerCase()}`)
    .join('')
}

const clientIdentity = computed(() => {
  const current = profile.value
  if (!current)
    return '—'
  const value = current.attributes.find(attribute => attribute.key === 'client_identifier' || (!attribute.key && attribute.label === '客户端标识'))?.value ?? '—'
  if (current.provider === 'antigravity')
    return value.replace(/^antigravity\/hub\//, 'Antigravity/Hub/').replace(/^antigravity\/cli\//, 'Antigravity/CLI/')
  return current.provider === 'xai' ? toPascalCase(value) : value
})

const authProtocol = computed(() => {
  const value = profile.value?.attributes.find(attribute => attribute.key === 'token_auth' || (!attribute.key && attribute.label === 'Token 认证'))?.value
  if (!value)
    return '—'
  return toPascalCase(value)
})

const runtimeEnvironment = computed(() => {
  const target = profile.value?.target
  if (!target)
    return { primary: '—', details: [] as string[] }

  const present = (value: string) => value.trim() !== '' && value !== '—' && value.toLowerCase() !== 'unknown'
  const primary = [target.osType === 'macOS' ? 'Mac OS' : target.osType, target.osVersion].filter(present).join(' ')
  const details = [target.arch, target.terminal].filter(present)
  return {
    primary: primary || '—',
    details,
  }
})

watch(
  () => props.profiles,
  (profiles) => {
    if (!profiles.some(item => item.provider === activeProvider.value))
      activeProvider.value = profiles[0]?.provider ?? ''
  },
  { immediate: true },
)

function providerLabel(provider: string) {
  return formatProviderLabel(provider)
}
</script>

<template>
  <BaseCard as="article" title="上游请求身份" class="@container/profile flex min-h-95 w-full flex-col">
    <template #actions>
      <BaseSegmented
        v-if="providerOptions.length > 1"
        v-model="activeProvider"
        :label="t('dashboard.clientIdentity.provider')"
        :options="providerOptions"
        display="icon"
        class="max-w-full"
      />
    </template>

    <template #body>
      <BaseEmpty v-if="!profile" :title="t('dashboard.clientIdentity.empty')" surface="inset" class="min-h-71.75 flex-1 place-content-center" />

      <section v-else-if="passthrough" class="grid min-w-0 flex-1 content-center gap-2 rounded-cp-lg bg-cp-fill-alter/70 p-6">
        <strong class="text-xl text-cp-text">{{ t('settings.clientProfile.passthrough') }}</strong>
        <p class="m-0 text-cp-sm text-cp-text-secondary">
          {{ t('settings.clientProfile.passthroughHelp') }}
        </p>
      </section>
      <div v-else class="flex flex-1">
        <section
          :aria-label="t('dashboard.clientIdentity.attributes')"
          class="grid min-w-0 flex-1 content-between gap-4 rounded-cp-lg bg-cp-fill-alter/70 p-4 @sm/profile:gap-5 @sm/profile:px-6 @sm/profile:py-5"
          :class="
            verifiedLabel || checkedLabel || defaultReleaseStatus
              ? 'sm:grid-rows-[auto_minmax(0,1fr)_auto_auto]'
              : 'sm:grid-rows-[auto_minmax(0,1fr)_auto]'
          "
        >
          <div class="flex min-w-0 flex-wrap items-center justify-between gap-3">
            <div class="flex min-w-0 items-center gap-2 text-cp-text">
              <span class="inline-flex size-7 shrink-0 items-center justify-center rounded-lg bg-cp-fill-tertiary">
                <Box class="size-3.75 text-cp-text-secondary" />
              </span>
              <span class="truncate text-cp-xs leading-none font-heavy">{{ profile.product }}</span>
            </div>
            <span
              class="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-cp-sm leading-none font-bold"
              :class="identityStatus.tone"
            >
              <component :is="identityStatus.icon" class="size-3.5" />
              <TextDetail :text="identityStatus.title">{{ identityStatus.label }}</TextDetail>
            </span>
          </div>

          <div class="grid min-h-0 content-center">
            <div class="flex min-w-0 flex-wrap items-baseline gap-x-2.5 gap-y-1.5">
              <strong
                :aria-label="profile.version"
                class="inline-flex max-w-full min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1 font-mono leading-none tabular-nums"
              >
                <span class="wrap-break-word text-[27px] leading-[1.05] font-heavy text-cp-text">
                  {{ versionParts.release }}
                </span>
                <span v-if="versionParts.prerelease" class="text-cp-sm font-bold wrap-anywhere text-cp-text-secondary">
                  {{ versionParts.prerelease }}
                </span>
              </strong>
              <span
                v-if="profile.build"
                class="shrink-0 font-mono text-[10px] leading-none font-emphasis tabular-nums text-cp-text-quaternary"
              >
                {{ t('common.fields.build') }} {{ profile.build }}
              </span>
            </div>
          </div>

          <dl
            class="m-0 grid min-w-0 gap-5 sm:gap-7"
            :class="profile.provider === 'xai' ? 'sm:grid-cols-[0.62fr_1.28fr_0.94fr]' : 'sm:grid-cols-[0.72fr_1.28fr]'"
          >
            <div v-if="profile.provider === 'xai'" class="min-w-0">
              <dt class="flex items-center gap-1.5 text-[10px] leading-none font-bold text-cp-text-quaternary">
                <ShieldCheck class="size-3.25 text-cp-text-tertiary" />
                {{ t('dashboard.clientIdentity.authProtocol') }}
              </dt>
              <dd
                class="mt-2 mb-0 truncate font-mono text-cp-lg leading-none font-bold tabular-nums text-cp-text"
              >
                {{ authProtocol }}
              </dd>
            </div>

            <div class="min-w-0">
              <dt class="flex items-center gap-1.5 text-[10px] leading-none font-bold text-cp-text-quaternary">
                <Monitor class="size-3.25 text-cp-text-tertiary" />
                {{ profile.provider === 'openai' || profile.provider === 'antigravity' ? '模拟运行环境' : '运行环境' }}
              </dt>
              <dd
                class="mt-2 mb-0 truncate font-mono text-cp-lg leading-none font-bold tabular-nums text-cp-text"
              >
                {{ runtimeEnvironment.primary }}
                <span v-if="runtimeEnvironment.details.length" class="text-cp-xs font-emphasis text-cp-text-secondary">
                  <template v-for="detail in runtimeEnvironment.details" :key="detail"> · {{ detail }} </template>
                </span>
              </dd>
            </div>

            <div class="min-w-0">
              <dt class="flex items-center gap-1.5 text-[10px] leading-none font-bold text-cp-text-quaternary">
                <Terminal class="size-3.25 text-cp-text-tertiary" />
                客户端标识
              </dt>
              <dd
                class="mt-2 mb-0 font-mono text-[16px] leading-snug font-heavy wrap-anywhere tabular-nums text-cp-text"
                :aria-label="clientIdentity"
              >
                {{ clientIdentity }}
              </dd>
            </div>
          </dl>

          <footer
            v-if="verifiedLabel || checkedLabel || defaultReleaseStatus"
            class="flex min-w-0 flex-wrap items-center justify-between gap-x-4 gap-y-2 text-[10px] leading-snug font-emphasis text-cp-text-quaternary"
          >
            <div v-if="defaultReleaseStatus" class="grid w-full min-w-0 gap-1.5" aria-label="默认 Desktop 画像更新">
              <span
                class="inline-flex w-fit max-w-full items-center gap-1.5 rounded-lg px-2 py-1 text-cp-xs font-bold"
                :class="defaultReleaseStatus.tone"
              >
                <component :is="defaultReleaseStatus.icon" class="size-3.5 shrink-0" />
                <TextDetail :text="defaultReleaseStatus.title">{{ defaultReleaseStatus.label }}</TextDetail>
              </span>
              <span v-if="profile.release?.error" class="wrap-anywhere text-cp-text-secondary">{{ profile.release.error }}</span>
            </div>
            <span v-if="verifiedLabel">{{ verifiedLabel }}</span>
            <span v-if="checkedLabel">{{ checkedLabel }}</span>
          </footer>
        </section>
      </div>
    </template>
  </BaseCard>
</template>
