<script setup lang="ts">
import type { ProfileActivityLevel, ProfileActivityMode } from '../../utils/accountProfileStatistics'
import type { AccountProfileDailyUsage } from '@/api'
import { computed, shallowRef, useTemplateRef, watch } from 'vue'
import BaseEmpty from '@/components/base/BaseEmpty.vue'

import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { t } from '@/i18n'
import { buildProfileActivityGrid, profileActivityCellLabel } from '../../utils/accountProfileStatistics'

const props = defineProps<{
  dailyUsage: AccountProfileDailyUsage[] | null
}>()

const mode = shallowRef<ProfileActivityMode>('daily')
const modeOptions = [
  { label: '每日', value: 'daily' },
  { label: '每周', value: 'weekly' },
  { label: '累计', value: 'cumulative' },
]
const levelClasses: Record<ProfileActivityLevel, string> = {
  0: 'bg-cp-activity-level-0',
  1: 'bg-cp-activity-level-1',
  2: 'bg-cp-activity-level-2',
  3: 'bg-cp-activity-level-3',
  4: 'bg-cp-activity-level-4',
}
const grid = computed(() => buildProfileActivityGrid(props.dailyUsage ?? [], mode.value))
const labels = computed(() => {
  const result = new Map<string, string>()
  for (const week of grid.value.weeks) {
    for (const cell of week.cells) {
      if (!cell.isFuture)
        result.set(cell.date, profileActivityCellLabel(cell, mode.value))
    }
  }
  return result
})
const selectedDate = shallowRef<string | null>(null)
const focusedDate = shallowRef('')
const tabDate = computed(() => labels.value.has(focusedDate.value) ? focusedDate.value : grid.value.rangeEnd)
const calendar = useTemplateRef<HTMLElement>('calendar')
function selectDay(date: string) {
  focusedDate.value = date
  selectedDate.value = date
}
function moveFocus(event: KeyboardEvent, week: number, day: number) {
  switch (event.key) {
    case 'ArrowLeft':
      week -= 1
      break
    case 'ArrowRight':
      week += 1
      break
    case 'ArrowUp':
      day -= 1
      break
    case 'ArrowDown':
      day += 1
      break
    default: return
  }
  event.preventDefault()
  const next = grid.value.weeks[week]?.cells[day]
  if (next && !next.isFuture)
    calendar.value?.querySelector<HTMLButtonElement>(`[data-date="${next.date}"]`)?.focus()
}
watch(mode, () => {
  selectedDate.value = null
})
const rangeLabel = computed(() => `${grid.value.rangeStart} 至 ${grid.value.rangeEnd}`)
const monthLabels = computed(() =>
  grid.value.weeks.flatMap((week, weekIndex) =>
    week.monthLabel ? [{ label: week.monthLabel, weekIndex }] : [],
  ),
)
</script>

<template>
  <section class="min-w-0" aria-labelledby="profile-token-activity-title">
    <div class="mb-4 flex flex-wrap items-end justify-between gap-3">
      <div>
        <h3 id="profile-token-activity-title" class="m-0 text-cp-lg font-heavy text-cp-text">
          {{ t('accounts.profile.activity.tokenActivity') }}
        </h3>
      </div>
      <BaseSegmented v-model="mode" :label="t('accounts.profile.activity.tokenActivityStatisticsMethod')" size="sm" :options="modeOptions" />
    </div>

    <BaseEmpty
      v-if="dailyUsage === null"
      :title="t('accounts.profile.activity.noTokenActivityYet')"
      description="本次未获取到每日 Token 活动。"
      size="sm"
      surface="none"
    />

    <div v-else class="overflow-x-auto pb-1" role="group" :aria-label="`Token 活动热力图，${rangeLabel}`">
      <div class="min-w-190">
        <div class="mb-1.5 grid gap-1" style="grid-template-columns: repeat(52, minmax(0, 1fr))">
          <!-- 首尾月份可能只占一周；标签固定在同一行，避免跨列占位触发自动换行。 -->
          <span
            v-for="(month, monthIndex) in monthLabels"
            :key="`${month.weekIndex}-${month.label}`"
            class="row-start-1 h-4 whitespace-nowrap text-[10px] leading-4 font-semibold text-cp-text-quaternary"
            :class="monthIndex === monthLabels.length - 1 ? 'text-right' : undefined"
            :style="{
              gridColumn: `${month.weekIndex + (monthIndex === monthLabels.length - 1 ? 0 : 1)} / span 2`,
            }"
          >
            {{ month.label }}
          </span>
        </div>
        <div ref="calendar" v-memo="[labels, tabDate]" class="grid gap-1" style="grid-template-columns: repeat(52, minmax(0, 1fr))">
          <div v-for="(week, weekIndex) in grid.weeks" :key="week.key" class="grid grid-rows-7 gap-1">
            <button
              v-for="(cell, dayIndex) in week.cells"
              :key="cell.date"
              type="button"
              class="aspect-square border-0 rounded-[3px] p-0 transition-colors motion-reduce:transition-none"
              :class="cell.isFuture ? 'invisible' : levelClasses[cell.level]"
              :disabled="cell.isFuture"
              :data-date="cell.date"
              :aria-label="labels.get(cell.date)"
              :tabindex="cell.date === tabDate ? 0 : -1"
              @mouseenter="selectedDate = cell.date"
              @focus="selectDay(cell.date)"
              @click="selectDay(cell.date)"
              @keydown="moveFocus($event, weekIndex, dayIndex)"
            />
          </div>
        </div>
      </div>
    </div>
    <p v-if="dailyUsage !== null" data-activity-detail class="mt-2 mb-0 min-h-4 text-cp-xs text-cp-text-secondary" aria-live="polite">
      {{ (selectedDate && labels.get(selectedDate)) || rangeLabel }}
    </p>
  </section>
</template>
