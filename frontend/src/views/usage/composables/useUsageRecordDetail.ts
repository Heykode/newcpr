import type { UsageDisplayRecord } from '../utils/records'
import type { ReplayDiagnosis, UsageRecordDetail } from '@/api'
import { computed, shallowReactive, shallowRef, watch } from 'vue'
import { getUsageRecordDetail } from '@/api'
import { useRequestState } from '@/composables/useRequestState'
import { normalizeUsageRecord } from '../utils/records'

export function useUsageRecordDetail() {
  const showDetailModal = shallowRef(false)
  const activeId = shallowRef('')
  const initialOutcome = shallowRef('')
  const replay = shallowRef<ReplayDiagnosis | null>(null)
  const details = shallowReactive(new Map<string, UsageRecordDetail>())
  const detail = computed(() => details.get(activeId.value))
  const selectedUsageRecord = computed(() => detail.value ? normalizeUsageRecord(detail.value) : null)
  const request = useRequestState()
  const detailIsError = computed(() => {
    const pair = replay.value
    const sample = activeId.value === pair?.failure.id ? pair.failure : pair?.recovery
    return ['failed', 'incomplete'].includes(detail.value?.logicalOutcome ?? sample?.logicalOutcome ?? initialOutcome.value)
  })

  async function loadDetail() {
    const id = activeId.value
    if (!id || !showDetailModal.value)
      return
    const sequence = request.start()
    try {
      if (details.has(id))
        return
      const result = await getUsageRecordDetail({ id }, { signal: request.signal, silent: true })
      if (!request.isCurrent(sequence))
        return
      details.set(id, result)
      if (!replay.value)
        replay.value = result.replay ?? null
    }
    catch (cause) {
      request.fail(sequence, cause)
    }
    finally {
      request.finish(sequence)
    }
  }

  function handleViewDetail(record: UsageDisplayRecord) {
    initialOutcome.value = record.outcome ?? ''
    activeId.value = record.id
    details.clear()
    replay.value = null
    showDetailModal.value = true
    void loadDetail()
  }

  function switchDetail(id: string) {
    const pair = replay.value
    if (!pair || (id !== pair.failure.id && id !== pair.recovery?.id))
      return
    activeId.value = id
    return loadDetail()
  }

  watch(showDetailModal, (open) => {
    if (!open) {
      request.invalidate({ resetLoading: false })
      details.clear()
      replay.value = null
    }
  }, { flush: 'sync' })

  return {
    showDetailModal,
    activeId,
    replay,
    detail,
    switchDetail,
    selectedUsageRecord,
    handleViewDetail,
    detailIsError,
    detailLoading: request.loading,
    detailError: request.error,
    reloadDetail: loadDetail,
  }
}
