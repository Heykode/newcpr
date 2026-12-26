import type { Ref } from 'vue'
import { useTimeoutFn } from '@vueuse/core'
import { watch } from 'vue'

export function useProxySearch(search: Ref<string>, reload: () => void, invalidate: () => void) {
  const { start, stop, isPending } = useTimeoutFn(reload, 300, { immediate: false })
  watch(() => search.value.trim(), () => {
    start()
    invalidate()
  }, { flush: 'sync' })

  // 重置后调用方立即加载首页，同步监听才能一并取消清空输入触发的延迟查询。
  function resetSearch() {
    search.value = ''
    stop()
  }

  return { resetSearch, searchPending: isPending }
}
