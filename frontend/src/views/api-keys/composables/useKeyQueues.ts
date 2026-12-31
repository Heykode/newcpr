import type { QueueCounts } from '@/api/modules/queues'
import { useDocumentVisibility } from '@vueuse/core'
import { shallowRef, watch } from 'vue'
import { getQueues } from '@/api/modules/queues'

export function useKeyQueues(visibleIds: () => string[]) {
  const counts = shallowRef(new Map<string, QueueCounts>())
  const loading = shallowRef(false)
  const refresh = shallowRef(0)
  const visibility = useDocumentVisibility()

  watch([visibleIds, visibility, refresh], async ([ids, state], _, onCleanup) => {
    counts.value = new Map()
    loading.value = false
    if (state !== 'visible' || !ids.length)
      return
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    const { signal } = controller
    loading.value = true
    try {
      const next = new Map<string, QueueCounts>()
      for (let i = 0; i < ids.length; i += 200) {
        const result = await getQueues({ clientKeyIds: ids.slice(i, i + 200) }, { signal, silent: true })
        if (signal.aborted)
          return
        for (const row of result.clientKeys)
          next.set(row.clientKeyId, row)
      }
      counts.value = next
    }
    catch {
      // 队列独立于密钥列表。查询不可用时保留配置上限，实时读数显示未知。
    }
    finally {
      if (!signal.aborted)
        loading.value = false
    }
  }, { immediate: true })
  return { counts, loading, reload: () => refresh.value++ }
}
