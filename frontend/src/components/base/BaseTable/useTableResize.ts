import type { Ref } from 'vue'
import type { BaseTableColumn, BaseTableProps } from './columns'
import { useStorage } from '@vueuse/core'
import { computed, onScopeDispose, shallowReactive, shallowRef, watch } from 'vue'
import { resolveColumns } from './columns'

export interface ColumnRuler {
  widths: Ref<Map<string, number>>
  reset: () => void
  start?: () => void
  finish?: (save: boolean) => void
}

export function useColumnRuler(id: string) {
  const widths = useStorage(`codex-proxy:table-widths:${id}`, new Map<string, number>(), undefined, {
    shallow: true,
    writeDefaults: false,
    serializer: {
      read(raw) {
        try {
          const data: unknown = JSON.parse(raw)
          if (data && typeof data === 'object' && !Array.isArray(data)) {
            return new Map(Object.entries(data).filter((pair): pair is [string, number] =>
              Number.isSafeInteger(pair[1]) && pair[1] > 0 && pair[1] <= 4096))
          }
        }
        catch { /* Ignore invalid preferences. */ }
        return new Map<string, number>()
      },
      write: value => JSON.stringify(Object.fromEntries(value)),
    },
  })
  return shallowReactive<ColumnRuler>({
    widths,
    reset() { widths.value = new Map() },
  })
}

export function useTableResize<Row extends object>(
  props: BaseTableProps<Row>,
  guide: Readonly<Ref<HTMLElement | null>>,
  table: Readonly<Ref<HTMLTableElement | null>>,
  onResize: (width: number, oldWidth: number, column: BaseTableColumn<Row>, event: PointerEvent | KeyboardEvent) => void,
) {
  const ruler = computed(() => props.ruler)
  const localWidths = shallowRef(new Map<string, number>())
  const draft = shallowRef<Map<string, number>>()
  // 标尺内的修改只更新草稿。没有列偏好来源的独立表格仍使用实例内的列宽。
  const widths = computed({
    get: () => draft.value ?? ruler.value?.widths.value ?? localWidths.value,
    set(next: Map<string, number>) {
      if (draft.value)
        draft.value = next
      else if (ruler.value)
        ruler.value.widths.value = next
      else
        localWidths.value = next
    },
  })
  const lastResize = shallowRef<{ key: string, widths: Map<string, number>, leading?: number[] }>()
  const columns = computed(() => {
    // 其他标签页更新列宽时，丢弃上一次拖动临时固定的左侧宽度。
    const layout = lastResize.value?.widths === widths.value
      ? lastResize.value
      : undefined
    const sized = new Set<string>()
    const resolved = resolveColumns(props.columns.map((column, index) => {
      const saved = canResize(column)
        ? widths.value.get(column.key)
        : undefined
      const width = saved === undefined
        ? layout?.leading?.[index]
        : clampWidth(column, saved)
      if (width !== undefined)
        sized.add(column.key)
      return width === undefined
        ? column
        : { ...column, width }
    }))
    for (const column of resolved)
      column.sized = sized.has(column.key)
    // 原本铺满的表格在弹性列全部手调后仍需分配余量，显式全定宽表格保持原有行为。
    if (widths.value.size && resolved.every(column => column.sized || column.sticky)) {
      const flexible = resolved.filter(column => !column.sticky)
      if (flexible.length) {
        const current = layout?.key
        const fill = flexible.find(column => !widths.value.has(column.key))
          ?? flexible.find(column => column.key !== current)
          ?? flexible[0]!
        fill.sized = false
      }
    }
    return resolved
  })
  let drag: { pointer: number, x: number, right: number, width: number, column: BaseTableColumn<Row> } | undefined
  const preview = shallowRef<{ key: string, width: number }>()
  const editing = computed(() => !!ruler.value?.finish)
  const headerHandles = computed(() => !ruler.value && props.resizable)
  const available = computed(() => !!table.value && !props.loading && columns.value.some(canResize))

  watch([ruler, available], ([editor, enabled], _, onCleanup) => {
    if (!editor || !enabled)
      return
    editor.start = () => {
      // 手动列宽按列 key 保存，拖动时临时固定的左列宽度只对当前布局有效。
      const original = editor.widths.value
      draft.value = original
      const layout = lastResize.value
      editor.finish = (save) => {
        cancel()
        if (save && draft.value && draft.value !== original)
          editor.widths.value = draft.value
        if (!save)
          lastResize.value = layout
        draft.value = undefined
        editor.finish = undefined
      }
    }
    onCleanup(() => {
      editor.finish?.(false)
      editor.start = undefined
    })
  }, { immediate: true })

  watch(() => props.columns.map(column => column.key).join('\0'), () => {
    cancel()
    resetLayout()
  })
  watch(() => props.loading, cancel)
  onScopeDispose(cancel)

  function resetLayout() {
    lastResize.value = undefined
  }

  function clearWidth(key: string) {
    if (drag || !widths.value.has(key))
      return false
    const next = new Map(widths.value)
    next.delete(key)
    widths.value = next
    return true
  }

  function canResize(column: BaseTableColumn<Row>) {
    return column.resizable ?? !['selection', 'index', 'expander', 'actions'].includes(column.kind ?? '')
  }

  function isEndColumn(key: string) {
    const index = columns.value.findIndex(column => column.key === key)
    return index >= 0 && (index === columns.value.length - 1 || columns.value[index + 1]?.sticky === 'right')
  }

  function minimumWidth(column: BaseTableColumn<Row>) {
    return column.resizeMin ?? column.minWidth ?? 64
  }

  function clampWidth(column: BaseTableColumn<Row>, value: number) {
    return Math.max(minimumWidth(column), Math.min(4096, Math.round(value)))
  }

  function commit(column: BaseTableColumn<Row>, width: number, previous: number, event: PointerEvent | KeyboardEvent) {
    if (width === previous)
      return
    // 普通边界由右侧弹性列消化变化。末端紧邻固定列时，保留左侧弹性以铺满容器。
    const header = (event.currentTarget as HTMLElement).closest<HTMLTableCellElement>('th, td')!
    const next = new Map(widths.value).set(column.key, width)
    lastResize.value = {
      key: column.key,
      widths: next,
      leading: isEndColumn(column.key)
        ? undefined
        : Array.from(header.closest('tr')!.cells).slice(0, header.cellIndex).map(cell => cell.getBoundingClientRect().width),
    }
    widths.value = next
    onResize(width, previous, column, event)
  }

  function start(event: PointerEvent, column: BaseTableColumn<Row>) {
    const handle = event.currentTarget as HTMLElement
    const header = handle.parentElement
    const root = table.value
    const viewport = guide.value?.parentElement
    if (props.loading || event.button !== 0 || drag || !header || !root || !viewport || !guide.value)
      return
    handle.setPointerCapture(event.pointerId)
    const bounds = header.getBoundingClientRect()
    const frame = viewport.getBoundingClientRect()
    drag = {
      pointer: event.pointerId,
      x: event.clientX,
      right: bounds.right - frame.left,
      width: header.offsetWidth,
      column,
    }
    // 容器可能高于实际表格，参考线止于末行或合计行。
    guide.value.style.maxHeight = `${editing.value
      ? bounds.bottom - frame.top
      : root.offsetHeight}px`
    guide.value.hidden = false
    move(event)
  }

  function move(event: PointerEvent) {
    if (!drag || drag.pointer !== event.pointerId || !guide.value)
      return
    // 拖动期间只移动参考线，避免弹性列重新分配空间导致手柄偏离指针。
    const next = clampWidth(drag.column, drag.width + event.clientX - drag.x)
    if (editing.value && preview.value?.width !== next)
      preview.value = { key: drag.column.key, width: next }
    guide.value.style.transform = `translateX(${Math.round(drag.right + next - drag.width)}px)`
  }

  function finish(event: PointerEvent) {
    if (!drag || drag.pointer !== event.pointerId)
      return
    const { column, x, width } = drag
    cancel()
    commit(column, clampWidth(column, width + event.clientX - x), width, event)
  }

  function cancel() {
    drag = undefined
    preview.value = undefined
    if (guide.value)
      guide.value.hidden = true
  }

  function keydown(event: KeyboardEvent, column: BaseTableColumn<Row>) {
    if (drag && event.key === 'Escape') {
      event.preventDefault()
      event.stopPropagation()
      cancel()
      return
    }
    const header = (event.currentTarget as HTMLElement).parentElement
    if (props.loading || drag || !header || !['ArrowLeft', 'ArrowRight'].includes(event.key))
      return
    event.preventDefault()
    const width = header.offsetWidth
    const delta = event.key === 'ArrowLeft'
      ? -8
      : 8
    commit(column, clampWidth(column, width + delta), width, event)
  }

  return {
    columns,
    editing,
    headerHandles,
    preview,
    resetLayout,
    clearWidth,
    canResize,
    minimumWidth,
    isEndColumn,
    start,
    move,
    finish,
    cancel,
    keydown,
  }
}
