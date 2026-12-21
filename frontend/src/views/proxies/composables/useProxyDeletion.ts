import type { Ref } from 'vue'
import type { OutboundProxyRecord } from '@/api'
import { chunk } from 'es-toolkit'
import { computed, shallowRef } from 'vue'
import { deleteProxies, MAX_PROXY_BATCH_SIZE, previewProxyDeletion } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useRequestState } from '@/composables/useRequestState'
import { t } from '@/i18n'
import { proxyBatchFailure, proxyRequestFailure } from '../utils/batch'

type DeleteTarget = Pick<OutboundProxyRecord, 'id' | 'revision' | 'name'> & { bindingSnapshot: string }

export function useProxyDeletion(options: {
  selected: Ref<Map<string, OutboundProxyRecord>>
  blocked: () => boolean
  reload: () => Promise<boolean>
}) {
  const request = useRequestState()
  const preview = useRequestState()
  const deleting = computed(() => request.loading.value || preview.loading.value)
  const showDelete = shallowRef(false)
  const pendingDelete = shallowRef<DeleteTarget[]>([])
  const linked = shallowRef({ business: 0, maintenance: 0, pending: 0 })

  function cancelPreview() {
    preview.invalidate()
    if (!request.loading.value)
      showDelete.value = false
  }

  async function requestDelete(proxy?: OutboundProxyRecord) {
    if (showDelete.value || deleting.value || options.blocked())
      return
    const rows = proxy ? [proxy] : [...options.selected.value.values()]
    if (!rows.length)
      return
    // 先固定页面版本，再一次预览全部目标，避免同一资料跨删除批次重复计数。
    const targets = rows.map(({ id, revision, name }) => ({ id, revision, name }))
    const requestId = preview.start()
    try {
      const { business, maintenance, pending, snapshots } = await previewProxyDeletion(targets.map(row => row.id), { silent: true, signal: preview.signal })
      if (!preview.isCurrent(requestId))
        return
      if (![business, maintenance, pending].every(n => Number.isSafeInteger(n) && n >= 0)
        || !snapshots || targets.some(({ id }) => !/^[a-f0-9]{64}$/u.test(snapshots[id] ?? ''))) {
        toast.warning(t('proxies.actions.previewFailed'))
        return
      }
      pendingDelete.value = targets.map(row => ({ ...row, bindingSnapshot: snapshots[row.id]! }))
      linked.value = { business, maintenance, pending }
      showDelete.value = true
    }
    catch {
      if (preview.isCurrent(requestId))
        toast.warning(t('proxies.actions.previewFailed'))
    }
    finally {
      preview.finish(requestId)
    }
  }

  async function removeTargets(targets: DeleteTarget[], signal?: AbortSignal) {
    const removed = new Set<string>()
    let failure = ''
    try {
      for (const group of chunk(targets, MAX_PROXY_BATCH_SIZE)) {
        if (signal?.aborted)
          break
        const commands = group.map(({ id, revision, bindingSnapshot }) => ({ id, revision, bindingSnapshot }))
        const results = await deleteProxies(commands, { silent: true, signal })
        if (signal?.aborted)
          break
        if (!Array.isArray(results) || results.length !== group.length) {
          failure = t('proxies.batchTest.resultUnknown')
          break
        }
        let stop = false
        for (const [index, proxy] of group.entries()) {
          const result = results[index]
          if (result?.status === 'succeeded' && result.data?.configRevision > 0) {
            removed.add(proxy.id)
            continue
          }
          const reason = proxyBatchFailure(result)
          if (!failure || reason.status === 'unknown')
            failure = `${proxy.name}：${reason.message}`
          stop ||= reason.stop
        }
        if (stop)
          break
      }
    }
    catch (error) {
      failure = proxyRequestFailure(error).message
    }
    return { removed, failure }
  }

  async function confirmDelete() {
    const targets = pendingDelete.value
    if (!showDelete.value || !targets.length || deleting.value || options.blocked())
      return
    const requestId = request.start()
    try {
      const { removed, failure } = await removeTargets(targets, request.signal)
      if (!request.isCurrent(requestId))
        return
      for (const id of removed)
        options.selected.value.delete(id)
      const refreshed = await options.reload().catch(() => false)
      if (!request.isCurrent(requestId))
        return
      showDelete.value = false
      const summary = []
      if (targets.length > 1)
        summary.push(t('proxies.actions.deleteSummary', { removed: removed.size, total: targets.length }))
      else if (removed.size)
        summary.push(t('proxies.actions.deleted'))
      if (failure)
        summary.push(failure)
      if (!refreshed)
        summary.push(t('proxies.actions.refreshFailed'))
      const notify = failure || !refreshed ? toast.warning : toast.success
      notify(summary.join(' · '))
    }
    finally {
      request.finish(requestId)
    }
  }

  return { showDelete, pendingDelete, linked, deleting, requestDelete, confirmDelete, cancelPreview }
}
