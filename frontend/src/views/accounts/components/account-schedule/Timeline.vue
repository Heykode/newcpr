<script setup lang="ts">
import type { Occurrence, Span } from './intervals'
import type { Account, Shift } from './model'
import { Activity, GripVertical, ListMinus } from '@lucide/vue'
import { useEventListener, useResizeObserver, useTimeoutFn } from '@vueuse/core'
import { computed, onUpdated, shallowRef, useTemplateRef } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import { actionColumnWidth, defineTableColumns } from '@/components/base/BaseTable/columns'
import BaseTable from '@/components/base/BaseTable/index.vue'
import { t } from '@/i18n'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import { DAY, duration, hm, intervalLabel, mod, occurrences } from './intervals'

defineOptions({ inheritAttrs: false })
const props = defineProps<{ rulesByAccount: ReadonlyMap<string, Shift[]>, view: Span, rows: Account[], bands: (Span & { count: number })[], pendingShift?: Shift }>()
const emit = defineEmits<{ edit: [rule: Shift], change: [rule: Shift], removeAccount: [id: string], create: [id: string] }>()
const range = computed(() => props.view.end - props.view.start)
type ScheduleRow = Account & { shifts: Occurrence[] }
const shiftColors = {
  blue: 'bg-cp-blue-container-strong! text-cp-blue-on-container!',
  cyan: 'bg-cp-cyan-container-strong! text-cp-cyan-on-container!',
  purple: 'bg-cp-purple-container-strong! text-cp-purple-on-container!',
} satisfies Record<Account['color'], string>
const shiftBarClass = 'absolute top-1/2 flex h-8! -translate-y-1/2! touch-none! items-center justify-start! gap-1 overflow-hidden rounded-[5px] px-1.25! text-left font-mono text-[11px]! font-semibold whitespace-nowrap select-none'
const coverageColors = [
  'bg-[repeating-linear-gradient(135deg,var(--cp-orange-container)_0_4px,var(--cp-orange-container-strong)_4px_6px)] text-cp-orange-on-container',
  'bg-cp-blue-container text-cp-blue-on-container',
  'bg-cp-blue-container-strong text-cp-blue-on-container',
  'bg-cp-blue-solid text-cp-bg-container',
]
const accountWidth = 176
const timelineMinWidth = 620
const operationsWidth = actionColumnWidth(1)
const columns = defineTableColumns<ScheduleRow>([
  {
    key: 'account',
    label: t('accounts.schedule.accountGroup'),
    kind: 'custom',
    fixed: 'left',
    width: accountWidth,
  },
  {
    key: 'schedule',
    label: t('accounts.schedule.dailyShifts'),
    kind: 'custom',
    minWidth: timelineMinWidth,
    // 与下方覆盖条共用固定侧栏，只让时间轴占用剩余宽度。
    grow: 1,
  },
  {
    key: 'operations',
    label: t('accounts.schedule.operations'),
    kind: 'actions',
    width: operationsWidth,
    emptyText: '',
  },
])
const rows = computed<ScheduleRow[]>(() => props.rows.map(account => ({
  ...account,
  shifts: occurrences(props.rulesByAccount.get(account.id) ?? [], props.view),
})))
const pendingSegments = computed(() => props.pendingShift
  ? occurrences([props.pendingShift], props.view)
  : [])
const table = useTemplateRef('table')
const coverageViewport = useTemplateRef('coverageViewport')
function syncHorizontalScroll(event: Event) {
  const source = event.target
  if (!(source instanceof HTMLElement))
    return
  const destination = source === coverageViewport.value
    ? table.value?.getScrollElement()
    : coverageViewport.value
  if (destination && destination.scrollLeft !== source.scrollLeft)
    destination.scrollLeft = source.scrollLeft
}
function percent(t: number) {
  return (t - props.view.start) / range.value * 100
}
function layout(span: Span) {
  const start = Math.max(span.start, props.view.start)
  const end = Math.min(span.end, props.view.end)
  return { left: `${percent(start)}%`, width: `${Math.max(0, (end - start) / range.value * 100)}%` }
}
const ticks = computed(() => {
  const step = [1, 5, 15, 30, 60, 120, 180].find(v => range.value / v <= 12) ?? 240
  const result = [props.view.start]
  for (let m = Math.ceil((props.view.start + 1) / step) * step; m <= props.view.end - step * 0.6; m += step) {
    if (m - props.view.start >= step * 0.6)
      result.push(m)
  }
  return result
})
const maxCoverage = computed(() => Math.max(1, ...props.bands.map(b => b.count)))
function bandTime(minute: number) {
  return minute >= DAY
    ? `${t('accounts.schedule.nextDay')} ${hm(minute)}`
    : hm(minute)
}
const coverageBands = computed(() => props.bands.map(band => ({
  ...band,
  detail: `${bandTime(band.start)} – ${bandTime(band.end)} · ${band.count} ${t('accounts.schedule.onDutyUnit')}`,
})))
const innerTicks = computed(() => ticks.value.slice(1))
function tickLabel(minute: number) {
  return minute === DAY
    ? t('accounts.schedule.nextMidnight')
    : hm(minute)
}
function newRule(account: string, start: number, end: number, id = ''): Shift {
  if (end - start === DAY)
    return { id, account, start: 0, end: 0 }
  return {
    id,
    account,
    start: mod(start, DAY),
    end: mod(end, DAY),
  }
}
interface Gesture {
  mode: 'create' | 'move' | 'start' | 'end'
  account: string
  item?: Occurrence
  pointer: number
  x: number
  left: number
  width: number
  span: Span
  moved: boolean
}
const drag = shallowRef<Gesture>()
const preview = computed(() => {
  const g = drag.value
  if (!g?.moved || g.span.end <= g.span.start)
    return
  const rule = newRule(g.account, g.span.start, g.span.end, g.item?.rule.id)
  const others = (props.rulesByAccount.get(g.account) ?? []).filter(existing => existing.id !== rule.id)
  return {
    rule,
    shifts: occurrences([...others, rule], props.view),
  }
})
function visibleShifts(row: ScheduleRow) {
  return preview.value?.rule.account === row.id
    ? preview.value.shifts
    : row.shifts
}
function showGrip(s: Occurrence) {
  // 同一班次在窗口两端出现时，拖动标识只放在上班的一段
  return s.start >= props.view.start || s.start + DAY >= props.view.end
}
const tipAnchor = shallowRef<HTMLElement>()
const tipText = shallowRef('')
function hideTip() {
  tipAnchor.value = undefined
}
const { start: scheduleHide, stop: keepTip } = useTimeoutFn(hideTip, 150, { immediate: false })

function needsTip(bar: HTMLElement) {
  const labels = bar.querySelectorAll<HTMLElement>('[data-overflow-label]')
  return !labels.length || [...labels].some(label => label.clientWidth === 0 || label.scrollWidth > label.clientWidth || getComputedStyle(label).visibility === 'hidden')
}
function checkTip(bar = tipAnchor.value) {
  if (!bar?.isConnected || drag.value || !needsTip(bar)) {
    hideTip()
    return
  }
  tipText.value = bar.dataset.detail ?? ''
  tipAnchor.value = bar
}
function showTip(event: Event) {
  const element = event.currentTarget
  if (!(element instanceof HTMLElement) || (event.type === 'focus' && !element.matches(':focus-visible')))
    return
  keepTip()
  checkTip(element)
}
useEventListener(() => tipAnchor.value ? window : undefined, 'keydown', (event: KeyboardEvent) => {
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    hideTip()
  }
}, { capture: true })
useResizeObserver(tipAnchor, () => {
  if (tipAnchor.value)
    checkTip()
})
onUpdated(() => {
  if (tipAnchor.value)
    checkTip()
})

function eventMinute(x: number, g: Gesture) {
  const rel = Math.max(0, Math.min(1, (x - g.left) / g.width))
  return Math.max(props.view.start, Math.min(props.view.end, Math.round((props.view.start + rel * range.value) / 15) * 15))
}
function down(e: PointerEvent, account: string, items: Occurrence[]) {
  if (e.button !== 0 || !e.isPrimary || drag.value)
    return
  hideTip()
  const target = e.target as HTMLElement
  const bar = target.closest<HTMLElement>('[data-rule]')
  const item = bar
    ? items[Number(bar.dataset.rule)]
    : undefined
  const lane = e.currentTarget as HTMLElement
  const rect = lane.getBoundingClientRect()
  const mode = item
    ? (target.closest<HTMLElement>('[data-edge]')?.dataset.edge as 'start' | 'end' | undefined) ?? 'move'
    : 'create'
  drag.value = {
    mode,
    account,
    item,
    pointer: e.pointerId,
    x: e.clientX,
    left: rect.left,
    width: rect.width,
    moved: false,
    span: item ?? { start: 0, end: 0 },
  }
  lane.setPointerCapture(e.pointerId)
}
function move(e: PointerEvent) {
  const g = drag.value
  if (!g || g.pointer !== e.pointerId || (!g.moved && Math.abs(e.clientX - g.x) < 4))
    return
  let start: number, end: number
  if (!g.item) {
    const minute = eventMinute(e.clientX, g)
    const origin = eventMinute(g.x, g)
    start = Math.min(minute, origin)
    end = Math.max(minute, origin)
  }
  else {
    start = g.item.start
    end = g.item.end
    // 已有班次可拖过时间轴边缘，保持位移连续，在渲染和提交时折回一天内
    const delta = Math.round((e.clientX - g.x) / g.width * range.value / 15) * 15
    if (g.mode === 'move' && end - start < DAY) {
      start += delta
      end += delta
    }
    if (g.mode === 'start')
      start = Math.min(end - 1, Math.max(end - DAY, start + delta))
    if (g.mode === 'end')
      end = Math.max(start + 1, Math.min(start + DAY, end + delta))
  }
  drag.value = {
    ...g,
    moved: true,
    span: { start, end },
  }
}
function finish(e: PointerEvent) {
  move(e)
  const g = drag.value
  if (!g || g.pointer !== e.pointerId)
    return
  const rule = preview.value?.rule
  drag.value = undefined
  if (!g.moved || (!g.item && !rule)) {
    if (g.item) {
      emit('edit', g.item.rule)
    }
    else {
      const t = Math.min(eventMinute(e.clientX, g), props.view.end - 1)
      emit('edit', newRule(g.account, t, t + 60))
    }
    return
  }
  if (!rule)
    return
  if (!g.item)
    emit('edit', rule)
  else emit('change', rule)
}
function shiftLabel(s: Occurrence) {
  return intervalLabel(s.rule)
}
</script>

<template>
  <BaseTable ref="table" v-bind="$attrs" class="flex-1 tabular-nums [&_[data-column-key=schedule]]:px-3" column-layout="content" :columns="columns" :rows="rows" row-key="id" :stripe="false" @scroll.capture="syncHorizontalScroll">
    <template #header-schedule>
      <div class="relative h-8 min-w-0 font-mono text-[10px] font-normal whitespace-nowrap text-cp-text-secondary">
        <span v-for="tick in ticks" :key="tick" class="absolute bottom-2.5 -translate-x-1/2 first:translate-x-0" :style="{ left: `${percent(tick)}%` }">{{ tickLabel(tick) }}</span>
        <span class="absolute right-0 bottom-2.5">{{ view.end === DAY ? '24:00' : hm(view.end) }}</span>
      </div>
    </template>
    <template #account="{ row }">
      <button
        type="button" class="block w-full min-w-0 cursor-default rounded-cp-sm text-left focus-visible:outline-cp-primary"
        :data-detail="row.kind === 'group' || !row.group ? row.name : `${row.name} · ${row.group}`"
        @pointerenter="$event.pointerType !== 'touch' && showTip($event)" @pointerleave="scheduleHide()"
        @focus="showTip" @blur="scheduleHide()" @click="showTip"
      >
        <b data-overflow-label class="block truncate text-cp-sm">{{ row.name }}</b>
        <span class="flex items-center gap-1.5">
          <small v-if="row.kind === 'group' || row.group" data-overflow-label class="truncate text-cp-xs text-cp-text-secondary">{{ row.kind === 'group' ? t('accounts.schedule.group') : row.group }}</small>
          <AccountPlanBadge v-if="row.subscription" class="h-3.5! shrink-0 px-1! text-[9px]!" size="xs" :plan-type="row.subscription.planType" :plan-type-display="row.subscription.planTypeDisplay ?? t('accounts.schedule.unknownPlan')" :authentication-kind="row.subscription.authenticationKind" />
        </span>
      </button>
    </template>
    <template #operations="{ row }">
      <BaseIconButton
        size="sm" variant="destructive" :label="t('accounts.schedule.remove', { name: row.name })" :data-detail="t('accounts.schedule.removeTarget')"
        @pointerenter="$event.pointerType !== 'touch' && showTip($event)" @pointerleave="scheduleHide()" @focus="showTip" @blur="scheduleHide()"
        @click="hideTip(); emit('removeAccount', row.id)"
      >
        <ListMinus :size="14" aria-hidden="true" />
      </BaseIconButton>
    </template>
    <template #schedule="{ row }">
      <div class="relative h-16.25 min-w-0 touch-pan-y" :class="drag?.account === row.id && drag.moved ? 'cursor-grabbing' : 'cursor-crosshair'" :data-account="row.id" @pointerdown="down($event, row.id, row.shifts)" @pointermove="move" @pointerup="finish" @lostpointercapture.self="drag = undefined" @pointercancel="drag = undefined">
        <span
          v-for="tick in innerTicks" :key="tick" aria-hidden="true"
          class="pointer-events-none absolute top-1/2 size-1 -translate-1/2 rounded-full bg-cp-border-secondary"
          :style="{ left: `${percent(tick)}%` }"
        />
        <div v-if="!rulesByAccount.get(row.id)?.length && preview?.rule.account !== row.id && pendingShift?.account !== row.id" class="pointer-events-none absolute inset-0 z-1 flex items-center justify-center gap-2 text-cp-xs text-cp-text-secondary">
          {{ `${t('accounts.schedule.noShifts')} ` }}<BaseButton size="sm" variant="link" class="pointer-events-auto" :aria-label="t('accounts.schedule.addFor', { name: row.name })" @pointerdown.stop @click.stop="emit('create', row.id)">
            {{ t('accounts.schedule.addShift') }}
          </BaseButton>
        </div>
        <BaseButton
          v-for="(s, index) in visibleShifts(row)" :key="`${s.rule.id}-${Math.floor(s.start / DAY)}`" size="sm" variant="link" :data-rule="index" :data-detail="shiftLabel(s)"
          class="cursor-grab hover:z-2 hover:shadow-cp-tertiary focus-visible:z-2" :class="[shiftBarClass, shiftColors[row.color], { 'z-4 cursor-grabbing!': preview?.rule === s.rule, 'rounded-l-none!': s.start < view.start, 'rounded-r-none!': s.end > view.end }]"
          :style="layout(s)" :aria-label="`${row.name} ${shiftLabel(s)}${t('accounts.schedule.editSuffix')}`"
          @pointerenter="$event.pointerType !== 'touch' && showTip($event)" @pointerleave="scheduleHide()"
          @focus="showTip" @blur="scheduleHide()" @click="($event.detail === 0) && (hideTip(), emit('edit', s.rule))"
        >
          <span v-if="s.start >= view.start" class="absolute inset-y-0 left-0 z-1 w-2 cursor-ew-resize" data-edge="start" />
          <GripVertical v-if="showGrip(s)" :size="12" class="flex-none opacity-65" aria-hidden="true" />
          <span v-if="duration(s.rule) === DAY" class="truncate" data-overflow-label>{{ t('accounts.schedule.allDay') }}</span>
          <span v-else class="truncate" data-overflow-label>{{ hm(Math.max(view.start, s.start)) }} – {{ Math.floor(s.end / DAY) > Math.floor(Math.max(s.start, view.start) / DAY) ? `${t('accounts.schedule.nextDay')} ` : '' }}{{ hm(s.end) }}</span>
          <span v-if="s.end <= view.end" class="absolute inset-y-0 right-0 z-1 w-2 cursor-ew-resize" data-edge="end" />
        </BaseButton>
        <template v-if="pendingShift?.account === row.id">
          <span
            v-for="segment in pendingSegments" :key="segment.start" aria-hidden="true"
            class="pointer-events-none absolute top-1/2 z-3 h-8 -translate-y-1/2 rounded-[5px] bg-cp-primary/20 bg-[repeating-linear-gradient(135deg,transparent_0_4px,var(--cp-primary)_4px_6px)] opacity-60"
            :class="{ 'rounded-l-none': segment.start < view.start, 'rounded-r-none': segment.end > view.end }" :style="layout(segment)"
          />
        </template>
      </div>
    </template>
  </BaseTable>
  <div class="grid items-center py-1 tabular-nums" :style="{ gridTemplateColumns: `${accountWidth}px minmax(0,1fr) ${operationsWidth}px` }" role="group" :aria-label="t('accounts.schedule.coverage')">
    <span class="flex items-center gap-2 pl-3.5 text-xs font-bold text-cp-text-secondary"><Activity :size="15" />{{ t('accounts.schedule.coverage') }}</span>
    <div ref="coverageViewport" class="overflow-x-auto scrollbar-none" @scroll="syncHorizontalScroll">
      <div class="px-3" :style="{ minWidth: `${timelineMinWidth}px` }">
        <div class="relative flex h-9 items-center">
          <button
            v-for="band in coverageBands" :key="band.start" type="button"
            class="@container/count absolute h-5.75 cursor-help text-center text-[11px] leading-5.75 font-emphasis hover:brightness-95 focus-visible:z-1 focus-visible:outline-cp-primary"
            :class="coverageColors[Math.ceil(band.count * 3 / maxCoverage)]" :style="layout(band)"
            :data-detail="band.detail" :aria-label="band.detail"
            @click="showTip" @pointerenter="$event.pointerType !== 'touch' && showTip($event)" @pointerleave="scheduleHide()" @focus="showTip" @blur="scheduleHide()"
          >
            <span class="block truncate @max-[11px]/count:invisible" :class="{ '@max-[25px]/count:invisible': band.count >= 100, '@max-[33px]/count:invisible': band.count >= 1000 }">{{ band.count }}</span>
          </button>
        </div>
      </div>
    </div>
  </div>
  <BasePopover
    v-if="tipAnchor" :model-value="true" :reference-element="tipAnchor" placement="top" role="tooltip"
    class="absolute!" @update:model-value="!$event && hideTip()"
  >
    <template #trigger />
    <div class="max-w-[min(24rem,80vw)] px-3 py-2 font-mono text-cp-sm wrap-anywhere tabular-nums" @pointerenter="keepTip()" @pointerleave="scheduleHide()">
      {{ tipText }}
    </div>
  </BasePopover>
</template>
