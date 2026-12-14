import type { OutboundProxyRecord } from '@/api'
import { computed, onMounted, shallowRef } from 'vue'
import { getProxies } from '@/api'
import { useRequestState } from './useRequestState'

// Names and redacted endpoints can both be identical for independent bindings.
export function proxyDisambiguators(records: Iterable<Pick<OutboundProxyRecord, 'id' | 'name'>>) {
  const groups = new Map<string, Set<string>>()
  for (const { name, id } of records) {
    const key = name.trim()
    const ids = groups.get(key) ?? new Set<string>()
    ids.add(id)
    groups.set(key, ids)
  }
  const suffixes = new Map<string, string>()
  for (const ids of groups.values()) {
    if (ids.size < 2)
      continue
    const values = [...ids]
    let length = 6
    while (new Set(values.map(id => id.slice(-length))).size < ids.size)
      length++
    for (const id of ids)
      suffixes.set(id, id.slice(-length))
  }
  return suffixes
}

export function useProxyCatalog() {
  const proxies = shallowRef<OutboundProxyRecord[]>([])
  const suffixes = computed(() => proxyDisambiguators(proxies.value))
  const request = useRequestState()
  const { loading } = request

  async function loadProxies() {
    if (loading.value)
      return
    const requestId = request.start()
    const requestOptions = { signal: request.signal }
    try {
      const first = await getProxies({ page: 1, pageSize: 200 }, requestOptions)
      if (!request.isCurrent(requestId))
        return
      const items = [...first.items]
      for (let page = 2; page <= first.page.totalPages; page += 1) {
        const result = await getProxies({ page, pageSize: first.page.pageSize }, requestOptions)
        if (!request.isCurrent(requestId))
          return
        items.push(...result.items)
      }
      proxies.value = items
    }
    catch {}
    finally {
      request.finish(requestId)
    }
  }

  onMounted(() => void loadProxies())
  return { proxies, loading, loadProxies, suffixes }
}
