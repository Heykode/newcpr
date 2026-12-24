<script setup lang="ts">
import { useEventListener, useResizeObserver, useTimeoutFn } from '@vueuse/core'
import { clamp } from 'es-toolkit'
import { computed, nextTick, onBeforeUnmount, onMounted, shallowRef, useTemplateRef, watchPostEffect } from 'vue'

const props = withDefaults(
  defineProps<{
    maxHeight?: string | number
    height?: string | number
    horizontal?: boolean
    vertical?: boolean
    alwaysVisible?: boolean
  }>(),
  {
    maxHeight: undefined,
    height: undefined,
    horizontal: false,
    vertical: true,
    alwaysVisible: false,
  },
)

const emit = defineEmits<{
  scroll: [payload: { scrollTop: number, scrollLeft: number }]
}>()

const overflowTolerance = 1

function cssLength(value?: string | number) {
  return typeof value === 'number' ? `${value}px` : value
}

const rootRef = useTemplateRef<HTMLDivElement>('root')
const wrapRef = useTemplateRef<HTMLDivElement>('wrap')
const viewRef = useTemplateRef<HTMLElement>('view')
const verticalTrackRef = useTemplateRef<HTMLDivElement>('verticalTrack')
const horizontalTrackRef = useTemplateRef<HTMLDivElement>('horizontalTrack')
const verticalThumbRef = useTemplateRef<HTMLDivElement>('verticalThumb')
const horizontalThumbRef = useTemplateRef<HTMLDivElement>('horizontalThumb')
const thumbHeight = shallowRef(0)
const thumbTop = shallowRef(0)
const horizontalThumbWidth = shallowRef(0)
const horizontalThumbLeft = shallowRef(0)
const visible = shallowRef(false)
const verticalTrackHovering = shallowRef(false)
const horizontalTrackHovering = shallowRef(false)
type ScrollbarAxis = 'vertical' | 'horizontal'
const drag = shallowRef<{
  axis: ScrollbarAxis
  startPointer: number
  startScroll: number
  scale: number
}>()
const verticalDragging = computed(() => drag.value?.axis === 'vertical')
const horizontalDragging = computed(() => drag.value?.axis === 'horizontal')
const dragDocument = computed(() => drag.value ? document : null)

interface AxisMetrics {
  scrollRange: number
  thumbRange: number
}

const verticalMetrics: AxisMetrics = { scrollRange: 0, thumbRange: 0 }
const horizontalMetrics: AxisMetrics = { scrollRange: 0, thumbRange: 0 }

let scrollTopPosition = 0
let scrollLeftPosition = 0
let scrollFrameId: number | undefined
const hideDelay = 1600
let hideAt = 0
const { start: startHideTimer, stop: clearHideTimer, isPending: hidePending } = useTimeoutFn(
  () => {
    if (performance.now() < hideAt)
      startHideTimer()
    else
      visible.value = false
  },
  () => Math.ceil(hideAt - performance.now()),
  { immediate: false },
)

const canScrollY = computed(() => thumbHeight.value > 0)
const canScrollX = computed(() => horizontalThumbWidth.value > 0)
const showTracks = computed(() => props.alwaysVisible || visible.value)
const verticalScrollbarVisible = computed(
  () => showTracks.value || verticalDragging.value || verticalTrackHovering.value,
)
const horizontalScrollbarVisible = computed(
  () => showTracks.value || horizontalDragging.value || horizontalTrackHovering.value,
)
// 行展开和滚动时滑块会逐帧变化，单独更新样式，避免带着整个内容插槽重新渲染。
watchPostEffect(() => {
  const thumb = verticalThumbRef.value
  if (thumb) {
    thumb.style.height = `${thumbHeight.value}px`
    thumb.style.transform = `translateY(${thumbTop.value}px)`
  }
})
watchPostEffect(() => {
  const thumb = horizontalThumbRef.value
  if (thumb) {
    thumb.style.width = `${horizontalThumbWidth.value}px`
    thumb.style.transform = `translateX(${horizontalThumbLeft.value}px)`
  }
})

const rootClasses = computed(() => [
  'relative min-h-0 overflow-hidden',
  props.maxHeight != null || props.height != null ? undefined : 'h-full',
])
const wrapClasses = computed(() => [
  'min-h-0 max-h-[inherit] overflow-auto outline-none [scrollbar-width:none] [&::-webkit-scrollbar]:hidden [&::-webkit-scrollbar]:size-0',
  props.maxHeight != null ? undefined : 'h-full',
])
const verticalTrackClass = computed(() => (props.horizontal && canScrollX.value ? 'bottom-[var(--cp-scrollbar-track-inset-block-end,0.375rem)]' : 'bottom-[var(--cp-scrollbar-track-inset-block-end,0px)]'))
const horizontalTrackClass = computed(() => (props.vertical && canScrollY.value ? 'right-1.5' : 'right-0'))

function scheduleHideScrollbar() {
  if (drag.value || verticalTrackHovering.value || horizontalTrackHovering.value)
    return

  // 连续滚动只推迟截止时间，已有的定时器到期后再补足剩余时间。
  hideAt = performance.now() + hideDelay
  if (!hidePending.value)
    startHideTimer()
}

function activateScrollbar() {
  visible.value = true
  scheduleHideScrollbar()
}

function hideScrollbar() {
  clearHideTimer()
  visible.value = false
}

function setTrackHovering(axis: ScrollbarAxis, hovering: boolean) {
  if (axis === 'vertical') {
    verticalTrackHovering.value = hovering
    return
  }

  horizontalTrackHovering.value = hovering
}

function handleTrackMouseEnter(axis: ScrollbarAxis) {
  setTrackHovering(axis, true)
  visible.value = true
  clearHideTimer()
}

function handleTrackMouseLeave(axis: ScrollbarAxis) {
  setTrackHovering(axis, false)
  scheduleHideScrollbar()
}

function update() {
  const wrap = wrapRef.value
  if (!wrap) {
    return
  }

  measureVerticalScrollbar(wrap)
  measureHorizontalScrollbar(wrap)
  syncScrollbarPosition(wrap, true)
}

function measureVerticalScrollbar(wrap: HTMLElement) {
  if (!props.vertical) {
    verticalMetrics.scrollRange = 0
    verticalMetrics.thumbRange = 0
    thumbHeight.value = 0
    return
  }

  const clientHeight = wrap.clientHeight
  const scrollHeight = wrap.scrollHeight
  const scrollRange = clamp(scrollHeight - clientHeight, 0, Number.POSITIVE_INFINITY)
  const availableTrackHeight = trackLength(verticalTrackRef.value, clientHeight, 'top', 'bottom')
  if (scrollRange <= overflowTolerance || availableTrackHeight <= 0) {
    wrap.scrollTop = 0
    verticalMetrics.scrollRange = 0
    verticalMetrics.thumbRange = 0
    thumbHeight.value = 0
    return
  }

  const ratio = clientHeight / scrollHeight
  const nextThumbHeight = clamp(availableTrackHeight * ratio, 32, availableTrackHeight)
  verticalMetrics.scrollRange = scrollRange
  verticalMetrics.thumbRange = availableTrackHeight - nextThumbHeight
  thumbHeight.value = nextThumbHeight
}

function measureHorizontalScrollbar(wrap: HTMLElement) {
  if (!props.horizontal) {
    horizontalMetrics.scrollRange = 0
    horizontalMetrics.thumbRange = 0
    horizontalThumbWidth.value = 0
    return
  }

  const clientWidth = wrap.clientWidth
  const scrollWidth = wrap.scrollWidth
  const scrollRange = clamp(scrollWidth - clientWidth, 0, Number.POSITIVE_INFINITY)
  const availableTrackWidth = trackLength(horizontalTrackRef.value, clientWidth, 'left', 'right')
  if (scrollRange <= overflowTolerance || availableTrackWidth <= 0) {
    wrap.scrollLeft = 0
    horizontalMetrics.scrollRange = 0
    horizontalMetrics.thumbRange = 0
    horizontalThumbWidth.value = 0
    return
  }

  const ratio = clientWidth / scrollWidth
  const nextThumbWidth = clamp(availableTrackWidth * ratio, 32, availableTrackWidth)
  horizontalMetrics.scrollRange = scrollRange
  horizontalMetrics.thumbRange = availableTrackWidth - nextThumbWidth
  horizontalThumbWidth.value = nextThumbWidth
}

function trackLength(
  track: HTMLElement | null,
  viewportLength: number,
  startProperty: 'top' | 'left',
  endProperty: 'bottom' | 'right',
) {
  if (!track)
    return clamp(viewportLength - 8, 0, Number.POSITIVE_INFINITY)

  const style = getComputedStyle(track)
  const start = Number.parseFloat(style[startProperty])
  const end = Number.parseFloat(style[endProperty])
  const inset = (Number.isFinite(start) ? start : 4) + (Number.isFinite(end) ? end : 4)
  const root = rootRef.value
  const containerLength = root ? (startProperty === 'top' ? root.clientHeight : root.clientWidth) : viewportLength
  return clamp(containerLength - inset, 0, Number.POSITIVE_INFINITY)
}

function updateVerticalThumbPosition(scrollTop: number) {
  const { scrollRange, thumbRange } = verticalMetrics
  thumbTop.value = scrollRange > 0 ? (clamp(scrollTop, 0, scrollRange) / scrollRange) * thumbRange : 0
}

function updateHorizontalThumbPosition(scrollLeft: number) {
  const { scrollRange, thumbRange } = horizontalMetrics
  horizontalThumbLeft.value = scrollRange > 0 ? (clamp(scrollLeft, 0, scrollRange) / scrollRange) * thumbRange : 0
}

function syncScrollbarPosition(wrap: HTMLElement, force = false) {
  const scrollTop = wrap.scrollTop
  const scrollLeft = wrap.scrollLeft

  if (force || scrollTop !== scrollTopPosition) {
    updateVerticalThumbPosition(scrollTop)
  }
  if (force || scrollLeft !== scrollLeftPosition) {
    updateHorizontalThumbPosition(scrollLeft)
  }

  scrollTopPosition = scrollTop
  scrollLeftPosition = scrollLeft
}

async function scrollToTop() {
  const wrap = wrapRef.value
  if (wrap) {
    wrap.scrollTop = 0
    wrap.scrollLeft = 0
  }
  drag.value = undefined
  visible.value = false
  clearHideTimer()
  await nextTick()
  update()
}

async function scrollToBottom() {
  const wrap = wrapRef.value
  if (wrap) {
    wrap.scrollTop = wrap.scrollHeight
  }
  await nextTick()
  update()
}

function flushScrollFrame() {
  scrollFrameId = undefined
  const wrap = wrapRef.value
  if (!wrap) {
    return
  }

  syncScrollbarPosition(wrap)
  activateScrollbar()
  emit('scroll', {
    scrollTop: wrap.scrollTop,
    scrollLeft: wrap.scrollLeft,
  })
}

function handleScroll() {
  if (scrollFrameId !== undefined) {
    return
  }

  scrollFrameId = requestAnimationFrame(flushScrollFrame)
}

function handlePointerDown(axis: ScrollbarAxis, event: PointerEvent) {
  const wrap = wrapRef.value
  if (!wrap)
    return

  update()
  const vertical = axis === 'vertical'
  const { scrollRange, thumbRange } = vertical ? verticalMetrics : horizontalMetrics
  const track = event.currentTarget as HTMLElement
  const rect = track.getBoundingClientRect()
  const length = vertical ? rect.height : rect.width
  if (thumbRange <= 0 || length <= 0)
    return

  // 指针坐标包含祖先的 CSS 缩放，滑块行程按布局尺寸计算。按下时统一换算，拖动中无需重新测量。
  const size = vertical ? thumbHeight.value : horizontalThumbWidth.value
  const scale = length / (thumbRange + size)
  const pointer = vertical ? event.clientY : event.clientX
  if (event.target !== track) {
    event.preventDefault()
    drag.value = {
      axis,
      startPointer: pointer,
      startScroll: vertical ? wrap.scrollTop : wrap.scrollLeft,
      scale,
    }
    visible.value = true
    clearHideTimer()
    return
  }

  activateScrollbar()
  const offset = (pointer - (vertical ? rect.top : rect.left)) / scale - size / 2
  const scroll = (clamp(offset, 0, thumbRange) / thumbRange) * scrollRange
  if (vertical)
    wrap.scrollTop = scroll
  else
    wrap.scrollLeft = scroll
}

function handleDocumentPointerMove(event: PointerEvent) {
  const wrap = wrapRef.value
  if (!drag.value || !wrap)
    return

  const { axis, startPointer, startScroll, scale } = drag.value
  const vertical = axis === 'vertical'
  const { scrollRange, thumbRange } = vertical ? verticalMetrics : horizontalMetrics
  if (thumbRange <= 0)
    return

  const delta = (vertical ? event.clientY : event.clientX) - startPointer
  const scroll = startScroll + (delta / scale / thumbRange) * scrollRange
  if (vertical)
    wrap.scrollTop = scroll
  else
    wrap.scrollLeft = scroll
}

function handleDocumentPointerUp() {
  drag.value = undefined
  activateScrollbar()
}

onMounted(async () => {
  await nextTick()
  update()
})

onBeforeUnmount(() => {
  if (scrollFrameId !== undefined) {
    cancelAnimationFrame(scrollFrameId)
  }
})

useResizeObserver([wrapRef, viewRef], update)
useEventListener(wrapRef, 'scroll', handleScroll, { passive: true })
useEventListener(dragDocument, 'pointermove', handleDocumentPointerMove)
useEventListener(dragDocument, ['pointerup', 'pointercancel'], handleDocumentPointerUp)
useEventListener(rootRef, 'mouseenter', activateScrollbar)
useEventListener(rootRef, 'mousemove', activateScrollbar, { passive: true })
useEventListener(rootRef, 'mouseleave', hideScrollbar)
useEventListener(verticalTrackRef, 'mouseenter', () => handleTrackMouseEnter('vertical'))
useEventListener(verticalTrackRef, 'mouseleave', () => handleTrackMouseLeave('vertical'))
useEventListener(horizontalTrackRef, 'mouseenter', () => handleTrackMouseEnter('horizontal'))
useEventListener(horizontalTrackRef, 'mouseleave', () => handleTrackMouseLeave('horizontal'))

defineExpose({
  update,
  scrollToTop,
  scrollToBottom,
  wrapRef,
})
</script>

<template>
  <div ref="root" :class="rootClasses" :style="{ maxHeight: cssLength(maxHeight), height: cssLength(height) }">
    <div ref="wrap" data-scrollbar-wrap :class="wrapClasses" tabindex="0">
      <div ref="view">
        <slot />
      </div>
    </div>

    <div
      v-show="canScrollY"
      ref="verticalTrack"
      class="absolute right-0 bottom-0 top-[var(--cp-scrollbar-track-inset-block-start,0.25rem)] z-40 flex w-3 justify-end transition-opacity duration-200"
      :class="[verticalTrackClass, verticalScrollbarVisible ? 'opacity-100' : 'pointer-events-none opacity-0']"
      @pointerdown="handlePointerDown('vertical', $event)"
    >
      <div
        ref="verticalThumb"
        class="w-1.5 rounded-full bg-(--cp-scrollbar-thumb-bg) transition-colors duration-200 hover:bg-(--cp-scrollbar-thumb-hover-bg)"
        :class="verticalDragging ? 'bg-(--cp-scrollbar-thumb-hover-bg)' : ''"
      />
    </div>

    <div
      v-show="canScrollX"
      ref="horizontalTrack"
      class="base-scrollbar-track-x absolute bottom-0 left-0 z-40 flex h-3 items-end transition-opacity duration-200"
      :class="[horizontalTrackClass, horizontalScrollbarVisible ? 'opacity-100' : 'pointer-events-none opacity-0']"
      @pointerdown="handlePointerDown('horizontal', $event)"
    >
      <div
        ref="horizontalThumb"
        class="h-1.5 rounded-full bg-(--cp-scrollbar-thumb-bg) transition-colors duration-200 hover:bg-(--cp-scrollbar-thumb-hover-bg)"
        :class="horizontalDragging ? 'bg-(--cp-scrollbar-thumb-hover-bg)' : ''"
      />
    </div>
  </div>
</template>
