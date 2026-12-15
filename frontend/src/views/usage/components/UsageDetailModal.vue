<script setup lang="ts">
import { computed, nextTick, shallowRef, useTemplateRef, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { t } from '@/i18n'
import { useUsageRecordDetail } from '../composables/useUsageRecordDetail'
import RequestDiagnosticsPanel from './RequestDiagnosticsPanel.vue'
import UsageDetailState from './UsageDetailState.vue'
import UsageErrorDetail from './UsageErrorDetail.vue'
import UsageRecordDetail from './UsageRecordDetail.vue'
import UsageReplayDiagnosis from './UsageReplayDiagnosis.vue'

const {
  showDetailModal: visible,
  activeId,
  detail,
  selectedUsageRecord: record,
  replay,
  detailIsError,
  detailLoading: loading,
  detailError: error,
  handleViewDetail,
  switchDetail,
  reloadDetail,
} = useUsageRecordDetail()
const fullDetailId = shallowRef('')
const isError = computed(() => detailIsError.value && fullDetailId.value !== activeId.value)
const candidate = computed(() => {
  const pair = replay.value
  return !!pair?.recovery && !pair.verified && activeId.value === pair.failure.id
})
const body = useTemplateRef('body')
const overview = useTemplateRef('overview')
const options = computed(() => {
  const pair = replay.value
  if (!pair?.recovery)
    return []
  return [
    {
      value: pair.failure.id,
      label: t('usage.replay.failure'),
    },
    {
      value: pair.recovery.id,
      label: pair.verified
        ? t('usage.replay.recovery')
        : t('usage.replay.candidate'),
    },
  ]
})
const pairedRequestId = computed(() => options.value.find(option => option.value !== activeId.value)?.value)

const title = computed(() => {
  if (options.value.length)
    return t('usage.replay.details')
  return isError.value
    ? t('usage.error.errorDetails')
    : t('usage.request.usageRecordDetails')
})

// 首次切换保持上方诊断区的可见范围，切回时恢复各自的阅读位置
const positions = new Map<string, number>()
function open(record: Parameters<typeof handleViewDetail>[0]) {
  positions.clear()
  fullDetailId.value = ''
  handleViewDetail(record)
  if (body.value?.wrapRef)
    body.value.wrapRef.scrollTop = 0
}
watch(visible, (value) => {
  if (!value) {
    positions.clear()
    fullDetailId.value = ''
  }
})
async function switchRequest(id: string) {
  const viewport = body.value?.wrapRef
  const sharedOffset = Math.min(viewport?.scrollTop ?? 0, overview.value?.offsetHeight ?? 0)
  if (viewport)
    positions.set(activeId.value, viewport.scrollTop)
  await switchDetail(id)
  await nextTick()
  if (viewport && activeId.value === id)
    viewport.scrollTop = positions.get(id) ?? sharedOffset
}

defineExpose({ open })
</script>

<template>
  <BaseModal
    v-model="visible"
    :title="title"
    :description="t('usage.request.description')"
    :tone="isError && !options.length ? 'danger' : 'info'"
    size="xl"
    :body-scrollable="false"
  >
    <BaseScrollbar ref="body" class="-mr-2 pr-2 sm:-mr-3 sm:pr-3" :height="options.length ? 'min(42rem, 100dvh)' : undefined">
      <div class="grid min-w-0">
        <div v-if="replay?.verified" ref="overview" class="min-w-0 pb-4">
          <UsageReplayDiagnosis :replay="replay" />
        </div>
        <div v-if="options.length" class="sticky top-0 z-10 flex min-w-0 justify-end bg-cp-modal-bg pb-4">
          <BaseSegmented class="w-full sm:w-auto" :model-value="activeId" :aria-label="t('usage.replay.switchRequest')" :options="options" @update:model-value="switchRequest" />
        </div>
        <UsageDetailState v-if="loading || error" :loading="loading" :error="error" @retry="reloadDetail" />
        <UsageErrorDetail v-else-if="record && isError" :record="record" :candidate="candidate" />
        <UsageRecordDetail v-else-if="record" :record="record" :candidate="candidate" />
        <RequestDiagnosticsPanel
          v-if="record"
          :key="activeId"
          :request-id="record.requestId"
          :initial-detail="detail"
          :active="visible"
          :paired-request-id="pairedRequestId"
          @switch-request="switchRequest"
        />
      </div>
    </BaseScrollbar>

    <template #footer>
      <BaseButton v-if="isError" variant="soft" :disabled="loading || !!error || !record" @click="fullDetailId = activeId">
        {{ t('usage.request.fullDetail') }}
      </BaseButton>
      <BaseButton variant="primary" @click="visible = false">
        {{ t('common.actions.close') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
