<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import { CheckCheck, CircleHelp, Network, Server, Unplug } from '@lucide/vue'
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import ZPopover from '@/components/base/BasePopover.vue'
import ZScrollbar from '@/components/base/BaseScrollbar.vue'
import IconHintPopover from '@/components/IconHintPopover.vue'
import { upstreamCyberPolicy, usageErrorMessage, usageErrorOrigin, usageErrorReason, usageErrorSummary, usageErrorTitle } from '../utils/errors'
import { formatDuration } from '../utils/format'

const props = defineProps<{ record: UsageDisplayRecord }>()

const originIcons = {
  proxy: Network,
  upstream: Server,
  connection: Unplug,
  unknown: CircleHelp,
}

const { t } = useI18n({ useScope: 'global' })
const code = computed(() => props.record.errorCode || props.record.errorKind)
const errorType = computed(() => upstreamCyberPolicy(props.record) ? props.record.errorCode : props.record.errorKind || props.record.errorCode)
const origin = computed(() => usageErrorOrigin(props.record))
const outcome = computed(() => usageErrorTitle({ logicalOutcome: props.record.outcome ?? 'failed', errorCode: props.record.errorCode, errorKind: props.record.errorKind }))
const summary = computed(() => {
  const reason = usageErrorSummary(props.record) || usageErrorReason(code.value) || code.value
  if (reason)
    return reason
  return props.record.websocketCloseCode != null
    ? `WS ${props.record.websocketCloseCode}`
    : t('usage.error.noDetails')
})
const message = computed(() => usageErrorMessage(props.record, props.record.errorMessage, props.record.upstreamErrorMessage))
</script>

<template>
  <div class="min-w-0 py-0.5">
    <div class="flex min-w-0 items-center gap-1.5 text-cp-xs text-cp-text-secondary">
      <IconHintPopover
        class="inline-flex size-5 shrink-0 items-center justify-center"
        :class="origin.className"
        :label="origin.hint ? `${origin.label} · ${origin.hint}` : origin.label"
      >
        <component :is="originIcons[origin.kind ?? 'unknown']" class="size-3.5" aria-hidden="true" />
      </IconHintPopover>
      <span class="truncate">
        <span class="font-emphasis">{{ outcome }}</span>
        <span v-if="record.upstreamStatusCode != null" class="ms-1.5 font-mono">
          {{ t('usage.error.upstreamHttpStatus', { status: record.upstreamStatusCode }) }}
        </span>
        <span v-if="record.clientStatusCode != null && record.clientStatusCode !== record.upstreamStatusCode" class="ms-1.5 font-mono">
          {{ t('usage.error.clientHttpStatus', { status: record.clientStatusCode }) }}
        </span>
      </span>
      <IconHintPopover v-if="record.recovered" class="inline-flex shrink-0 text-cp-success-text" :label="t('usage.error.recovered')">
        <CheckCheck class="size-4" :stroke-width="2.25" aria-hidden="true" />
      </IconHintPopover>
    </div>
    <ZPopover class="mt-1 flex!" trigger="hover-click" :hover-delay="500" placement="top-start" role="tooltip">
      <template #trigger="{ open }">
        <button
          type="button"
          class="block min-w-0 cursor-pointer truncate rounded-cp-sm border-0 bg-transparent p-0 text-left text-cp-sm font-medium text-cp-text focus-visible:ring-2 focus-visible:ring-cp-control-outline"
          :aria-expanded="open"

          translate="no"
        >
          <template v-if="errorType && errorType !== summary">
            <code class="font-mono text-cp-xs text-cp-text-secondary">{{ errorType }}</code>
            <span class="mx-1 text-cp-text-secondary" aria-hidden="true">·</span>
          </template>
          <span>{{ summary }}</span>
        </button>
      </template>
      <ZScrollbar class="w-max max-w-[min(26rem,calc(100vw-2rem))]" :style="{ maxHeight: 'min(18rem, 60dvh)' }">
        <div class="grid gap-1 px-3 py-2 text-cp-sm leading-relaxed whitespace-pre-wrap select-text wrap-anywhere" translate="no">
          <span v-if="record.errorKind">
            {{ t('usage.error.failureClassification') }} · <code class="font-emphasis">{{ record.errorKind }}</code>
          </span>
          <span v-if="record.errorCode && record.errorCode !== record.errorKind">
            {{ t('usage.error.errorCode') }} · <code>{{ record.errorCode }}</code>
          </span>
          <span v-if="record.websocketCloseCode != null">
            {{ t('usage.error.websocketCloseCode') }} · <code>{{ record.websocketCloseCode }}</code>
          </span>
          <span v-if="record.retryAfterMs != null">
            {{ t('usage.error.retryAfter') }} · <code>{{ formatDuration(record.retryAfterMs) }}</code>
          </span>
          <span>{{ t('usage.error.errorMessage') }} · {{ message }}</span>
        </div>
      </ZScrollbar>
    </ZPopover>
  </div>
</template>
