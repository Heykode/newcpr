import type { Ref } from 'vue'
import { onScopeDispose, onUpdated, watch } from 'vue'

export function useMenuIndicator(current: Ref<string | undefined>, indicator: Readonly<Ref<HTMLElement | null>>) {
  let start: DOMRect | undefined
  let slide: Animation | undefined

  // 同一个选中项随分组展开、收起时直接跟随 CSS 锚点。切换选中项才记录当前位置。
  watch(current, () => {
    start ??= indicator.value?.getBoundingClientRect()
    slide?.cancel()
    slide = undefined
  })

  onUpdated(() => {
    const from = start
    start = undefined
    const element = indicator.value
    if (!from?.width || !from.height || !element)
      return

    const style = getComputedStyle(element)
    // 生产构建可能把 300ms 压缩为 .3s，Web Animations 始终使用毫秒。
    const time = style.getPropertyValue('--cp-motion-slow').trim()
    const duration = Number.parseFloat(time) * (time.endsWith('ms')
      ? 1
      : 1000)
    if (!duration || window.matchMedia('(prefers-reduced-motion: reduce)').matches)
      return
    const to = element.getBoundingClientRect()
    if (!to.width || !to.height)
      return

    // 背景已落在目标位置，只在合成层过渡位移和缩放，避免页面加载时逐帧重排。
    const move = `translate(${from.left - to.left}px, ${from.top - to.top}px)`
    const scale = `scale(${from.width / to.width}, ${from.height / to.height})`
    slide = element.animate({
      transform: [`${move} ${scale}`, 'none'],
    }, {
      duration,
      easing: style.getPropertyValue('--cp-ease-enter').trim() || 'cubic-bezier(0.22,1,0.36,1)',
    })
  })

  onScopeDispose(() => slide?.cancel())
}
