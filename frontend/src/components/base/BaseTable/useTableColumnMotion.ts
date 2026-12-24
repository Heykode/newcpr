import type { MaybeRefOrGetter } from 'vue'
import { usePreferredReducedMotion } from '@vueuse/core'
import { nextTick, onScopeDispose, toValue, watch } from 'vue'

const baseMotion = { duration: 200, easing: 'cubic-bezier(0.2, 0, 0, 1)' }

type Play = (element: Element, frames: PropertyIndexedKeyframes) => void

export function useTableColumnMotion(
  table: MaybeRefOrGetter<HTMLTableElement | null>,
  columnKeys: () => string[],
  onSettled: () => void,
) {
  const preferredMotion = usePreferredReducedMotion()
  let resizing = false
  const animations = new Set<Animation>()
  let pending: ((play: Play) => void) | undefined

  function cancel() {
    pending = undefined
    animations.forEach(animation => animation.cancel())
    animations.clear()
  }
  onScopeDispose(cancel)

  function release(this: Animation) {
    if (animations.delete(this) && !animations.size)
      onSettled()
  }

  const play: Play = (element, frames) => {
    const animation = element.animate(frames, baseMotion)
    animations.add(animation)
    animation.onfinish = release
    animation.oncancel = release
  }

  watch([columnKeys, preferredMotion], async ([keys, motion], [previousKeys]) => {
    const root = toValue(table)
    const resize = resizing
    resizing = false
    const sameOrder = keys.length === previousKeys.length && keys.every((key, index) => key === previousKeys[index])
    if (!root?.tHead || motion === 'reduce' || (sameOrder && !resize) || !keys.some(key => previousKeys.includes(key))) {
      const running = animations.size > 0
      cancel()
      if (running && motion === 'reduce')
        onSettled()
      return
    }

    // 调宽沿用当前画面的尺寸，换列则先清除上一次的位移再测量位置。
    const reorder = !sameOrder && keys.length === previousKeys.length && keys.every(key => previousKeys.includes(key))
    const widths = reorder
      ? undefined
      : prepareWidths(root, previousKeys, keys)
    cancel()
    const run = widths ?? prepareReorder(root)
    pending = run
    await nextTick()
    if (pending !== run)
      return
    pending = undefined
    if (!root.isConnected)
      return
    run(play)
    if (!animations.size)
      onSettled()
  })

  // 只为主动调宽和还原播放过渡，容器缩放和方向键连按直接更新。
  return {
    requestResize: () => { resizing = true },
    isMoving: () => !!pending || animations.size > 0,
    cancel,
  }
}

function prepareReorder(root: HTMLTableElement) {
  const elements = Array.from(root.querySelectorAll<HTMLElement>('[data-column-motion]'))
    .filter(element => element.closest('table') === root)
  const positions = elements.map(element => ({ element, left: element.getBoundingClientRect().left }))
  return (play: Play) => {
    const movements = positions.filter(({ element }) => element.isConnected)
      .map(({ element, left }) => ({ element, offset: left - element.getBoundingClientRect().left }))
    for (const { element, offset } of movements) {
      if (Math.abs(offset) >= 0.5) {
        play(element, {
          transform: [`translateX(${offset}px)`, 'translateX(0)'],
        })
      }
    }
  }
}

function measureColumn(cell: HTMLTableCellElement) {
  const style = getComputedStyle(cell)
  return {
    width: cell.getBoundingClientRect().width,
    left: cell.style.left,
    right: cell.style.right,
    paddingLeft: Number.parseFloat(style.paddingLeft),
    paddingRight: Number.parseFloat(style.paddingRight),
  }
}

function measureColumns(root: HTMLTableElement, previous: string[], keys: string[]) {
  const before = new Map(Array.from(root.tHead!.rows[0]!.cells, (cell, index) => [
    previous[index]!,
    measureColumn(cell),
  ]))
  // 隐藏的列会立即卸载。把空出的宽度暂借给相邻普通列的内边距，避免挤宽固定列。
  let gap = 0
  let last
  for (const [key, column] of before) {
    if (!keys.includes(key)) {
      gap += column.width
      continue
    }
    if (gap) {
      if (column.right && last) {
        last.width += gap
        last.paddingRight += gap
      }
      else {
        column.width += gap
        column.paddingLeft += gap
      }
    }
    gap = 0
    last = column
  }
  if (gap && last) {
    last.width += gap
    last.paddingRight += gap
  }
  return before
}

function prepareWidths(root: HTMLTableElement, previous: string[], keys: string[]) {
  const before = measureColumns(root, previous, keys)
  const tableWidth = root.getBoundingClientRect().width
  return (play: Play) => {
    const cols = root.querySelectorAll(':scope > colgroup > col')
    const cells = root.tHead?.rows[0]?.cells
    if (!cells || cells.length !== keys.length)
      return
    const targetWidth = root.getBoundingClientRect().width
    let rows: HTMLTableRowElement[] | undefined
    const changes: [Element, PropertyIndexedKeyframes][] = []
    keys.forEach((key, index) => {
      const old = before.get(key)
      const start = old?.width ?? 0
      const target = measureColumn(cells[index]!)
      const end = target.width
      if (Math.abs(start - end) >= 0.5) {
        const width = [`${start}px`, `${end}px`]
        changes.push([
          cols[index]!,
          { width, minWidth: width },
        ])
      }
      const { left, right } = target
      const gapLeft = (old?.paddingLeft ?? 0) - target.paddingLeft
      const gapRight = (old?.paddingRight ?? 0) - target.paddingRight
      if (old && !gapLeft && !gapRight && old.left === left && old.right === right)
        return
      rows ??= Array.from(root.rows).filter(row => row.cells.length === keys.length)
      for (const row of rows) {
        const cell = row.cells[index]!
        if (!old) {
          changes.push([
            cell,
            {
              opacity: [0, 1],
              overflow: ['clip', 'clip'],
            },
          ])
          continue
        }
        const frames: PropertyIndexedKeyframes = {}
        if (old.left && left && old.left !== left)
          frames.left = [old.left, left]
        if (old.right && right && old.right !== right)
          frames.right = [old.right, right]
        if (gapLeft || gapRight) {
          const style = getComputedStyle(cell)
          frames.paddingLeft = [`${Number.parseFloat(style.paddingLeft) + gapLeft}px`, style.paddingLeft]
          frames.paddingRight = [`${Number.parseFloat(style.paddingRight) + gapRight}px`, style.paddingRight]
        }
        changes.push([cell, frames])
      }
    })
    // 同步调整表格和 col 的实际宽度，表头、正文和合计共用同一份布局。
    if (Math.abs(tableWidth - targetWidth) >= 0.5) {
      play(root, {
        width: [`${tableWidth}px`, `${targetWidth}px`],
      })
    }
    for (const [element, frames] of changes)
      play(element, frames)
  }
}
