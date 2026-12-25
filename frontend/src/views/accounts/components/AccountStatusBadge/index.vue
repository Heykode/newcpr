<script setup lang="ts">
import type { Account, AccountErrorReason, AccountStatus } from '@/api'
import { computed } from 'vue'
import BasePopover from '@/components/base/BasePopover.vue'

import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import { t } from '@/i18n'
import { resolveAccountStatusPresentation } from './presenter'
import { useStatusClock } from './useStatusClock'

const props = withDefaults(
  defineProps<{
    errorProtection?: Account['errorProtection']
    quota?: Account['quota']
    status: AccountStatus
    errorReason?: AccountErrorReason | null
    errorMessage?: string | null
    rateLimitedUntil?: string | null
    nextRefreshAt?: string | null
    variant?: 'inline' | 'pill'
    align?: 'left' | 'center'
  }>(),
  {
    errorProtection: null,
    errorReason: null,
    errorMessage: null,
    rateLimitedUntil: null,
    nextRefreshAt: null,
    variant: 'inline',
    align: 'left',
  },
)

const now = useStatusClock()
const presentation = computed(() =>
  resolveAccountStatusPresentation({
    errorProtection: props.errorProtection,
    quota: props.quota,
    status: props.status,
    errorReason: props.errorReason,
    errorMessage: props.errorMessage,
    rateLimitedUntil: props.rateLimitedUntil,
    nextRefreshAt: props.nextRefreshAt,
    get now() {
      return now.value.getTime()
    },
  }),
)
</script>

<template>
  <BasePopover :disabled="!presentation.hasDetail" trigger="hover-click" placement="right" :offset="12">
    <template #trigger="{ open }">
      <component
        :is="presentation.hasDetail ? 'button' : 'span'"
        :type="presentation.hasDetail ? 'button' : undefined"
        :aria-label="presentation.hasDetail ? presentation.triggerLabel : undefined"
        :aria-expanded="presentation.hasDetail ? open : undefined"
        :aria-haspopup="presentation.hasDetail ? 'dialog' : undefined"
        class="group inline-flex min-w-0 rounded-sm border-0 bg-transparent p-0 text-left outline-none focus-visible:ring-2 focus-visible:ring-cp-control-outline"
        :class="presentation.hasDetail ? 'cursor-pointer' : 'cursor-default'"
      >
        <span
          v-if="variant === 'pill'"
          class="inline-flex h-7 shrink-0 items-center rounded-full px-2.5 text-cp-sm leading-none font-heavy transition-colors duration-150 motion-reduce:transition-none"
          :class="presentation.statusStyle.text"
        >
          {{ presentation.label }}
        </span>
        <span
          v-else
          data-account-status-mark
          class="inline-flex items-center text-cp-sm leading-none font-emphasis transition-colors duration-150 motion-reduce:transition-none"
          :class="[presentation.statusStyle.text, { 'justify-center': align === 'center' }]"
        >
          {{ presentation.label }}
        </span>
      </component>
    </template>

    <section class="flex max-h-[calc(100dvh-1.5rem)] w-88 max-w-[calc(100vw-2rem)] flex-col overflow-hidden rounded-cp-lg">
      <header class="flex shrink-0 items-start gap-3 bg-cp-popover-header-bg px-4 py-3">
        <span
          class="inline-flex size-9 shrink-0 items-center justify-center rounded-cp"
          :class="presentation.statusStyle.icon"
        >
          <component :is="presentation.icon" class="size-4.5" />
        </span>

        <div class="min-w-0 flex-1">
          <p class="text-cp-xs leading-none font-heavy tracking-[0.08em] text-cp-text-tertiary">
            {{ t('accounts.status.accountStatus') }}
          </p>
          <h3 class="mt-1.5 mb-0 text-cp-lg leading-5 font-heavy text-cp-text text-balance">
            {{ presentation.title }}
          </h3>
        </div>

        <span
          class="inline-flex h-5 shrink-0 items-center rounded-full px-2 text-[10px] leading-none font-heavy"
          :class="presentation.statusStyle.badge"
        >
          {{ presentation.label }}
        </span>
      </header>

      <div class="grid min-h-0 grid-cols-1 gap-3 overflow-x-hidden overflow-y-auto overscroll-contain px-4 py-3 text-cp-sm leading-5 wrap-anywhere">
        <p v-if="presentation.description" class="text-pretty font-emphasis text-cp-text-secondary">
          {{ presentation.description }}
        </p>

        <div
          v-if="presentation.rateLimitRecovery"
          class="flex items-center justify-between gap-3 rounded-cp bg-cp-fill-quaternary px-3 py-2"
        >
          <span class="font-heavy text-cp-text-tertiary">{{ t('accounts.status.expectedToRecover') }}</span>
          <span class="font-mono font-emphasis tabular-nums text-cp-text">
            {{ presentation.rateLimitRecovery }}
          </span>
        </div>

        <div v-if="presentation.protectionDetail" class="grid gap-1 rounded-cp bg-cp-fill-quaternary px-3 py-2 wrap-anywhere">
          <strong>{{ presentation.protectionDetail.title }} · {{ presentation.protectionDetail.time }}</strong>
          <span>{{ presentation.protectionDetail.description }}</span>
          <span>{{ presentation.protectionDetail.hint }}</span>
        </div>
        <div v-if="presentation.limitedGroups.length" class="grid gap-1.5">
          <span class="text-cp-xs font-emphasis text-cp-text-tertiary">{{ t('accounts.status.limitedGroups') }}</span>
          <BaseScrollbar max-height="216px">
            <dl class="m-0 grid gap-2">
              <div v-for="group in presentation.limitedGroups" :key="group.key" class="flex min-w-0 flex-wrap items-baseline justify-between gap-x-2 gap-y-1 rounded-cp bg-cp-fill-quaternary px-3 py-2">
                <dt class="min-w-0 font-emphasis wrap-anywhere text-cp-text">
                  {{ group.label }}
                </dt>
                <dd class="m-0 font-mono text-cp-xs tabular-nums text-cp-text-secondary">
                  {{ group.untilDisplay }}
                </dd>
              </div>
            </dl>
          </BaseScrollbar>
        </div>

        <div v-if="presentation.modelRateLimits.length" class="grid gap-1.5">
          <span class="text-cp-xs font-emphasis text-cp-text-tertiary">{{ t('accounts.status.limitedModels') }}</span>
          <BaseScrollbar max-height="216px">
            <dl class="m-0 grid gap-2">
              <div v-for="limit in presentation.modelRateLimits" :key="limit.model" class="rounded-cp bg-cp-fill-quaternary px-3 py-2">
                <dt class="flex min-w-0 flex-wrap items-baseline justify-between gap-2">
                  <span class="min-w-0 font-mono font-emphasis wrap-anywhere text-cp-text">{{ limit.model }}</span>
                  <span class="text-cp-xs text-cp-text-secondary">{{ limit.reason }}</span>
                </dt>
                <dd class="m-0 mt-1 flex flex-wrap justify-between gap-x-3 gap-y-1 text-cp-xs tabular-nums text-cp-text-secondary">
                  <span>{{ limit.timing }}</span>
                  <span v-if="limit.untilDisplay">{{ limit.untilDisplay }}</span>
                </dd>
              </div>
            </dl>
          </BaseScrollbar>
        </div>

        <div
          v-if="presentation.nextRefreshDisplay"
          class="flex items-center justify-between gap-3 rounded-cp bg-cp-fill-quaternary px-3 py-2"
        >
          <span class="font-heavy text-cp-text-tertiary">{{ t('accounts.status.refreshRetry') }}</span>
          <span class="font-mono font-emphasis tabular-nums text-cp-text">
            {{ presentation.nextRefreshDisplay }}
          </span>
        </div>

        <div class="space-y-2 rounded-cp bg-cp-fill-quaternary px-3 py-2.5">
          <p class="text-cp-xs leading-none font-heavy text-cp-text-tertiary">
            {{ t('accounts.status.recommendedAction') }}
          </p>
          <p class="text-pretty font-emphasis text-cp-text">
            {{ presentation.recoveryHint }}
          </p>
        </div>

        <div v-if="presentation.errorText" class="overflow-hidden rounded-cp bg-cp-fill-tertiary">
          <div class="flex items-center justify-between gap-3 px-3 pt-2.5 pb-1.5">
            <span class="text-cp-xs leading-none font-heavy text-cp-text-tertiary">{{ t('accounts.status.upstreamOriginalFeedback') }}</span>
            <span class="shrink-0 text-[10px] leading-none font-emphasis text-cp-text-quaternary">{{ t('accounts.status.forTroubleshootingOnly') }}</span>
          </div>
          <BaseScrollbar class="bg-cp-fill-quaternary" max-height="124px">
            <div class="px-3 py-2">
              <pre
                class="m-0 whitespace-pre-wrap wrap-break-word font-mono text-cp-xs leading-[1.55] font-emphasis text-cp-text-secondary"
              >{{ presentation.errorText }}</pre>
            </div>
          </BaseScrollbar>
        </div>
      </div>
    </section>
  </BasePopover>
</template>
