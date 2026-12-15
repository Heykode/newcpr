import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { errorMessage } from '@/utils/async'

// Desk queries return one extra row so large histories do not need a count query.
export function useDeskPage<T>(scope: () => string, query: (offset: number, signal: AbortSignal) => Promise<T[]>) {
  const rows = shallowRef<T[]>([])
  const offset = ref(0)
  const loading = ref(false)
  const error = ref('')
  const more = ref(false)
  let controller: AbortController | undefined
  async function load(next = offset.value) {
    controller?.abort()
    const request = new AbortController()
    controller = request
    loading.value = true
    error.value = ''
    try {
      const result = await query(next, request.signal)
      if (request.signal.aborted)
        return
      if (!result.length && next > 0) {
        await load(next - 50)
        return
      }
      offset.value = next
      rows.value = result.slice(0, 50)
      more.value = result.length > 50
    }
    catch (e) {
      if (!request.signal.aborted) {
        rows.value = []
        more.value = false
        error.value = errorMessage(e)
      }
    }
    finally {
      if (!request.signal.aborted)
        loading.value = false
    }
  }
  watch(scope, () => {
    rows.value = []
    offset.value = 0
    more.value = false
    void load()
  }, { immediate: true })
  onBeforeUnmount(() => controller?.abort())
  const page = computed(() => offset.value / 50 + 1)
  return { rows, page, more, loading, error, load }
}
