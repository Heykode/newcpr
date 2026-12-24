<script setup lang="ts">
import { formatTimeAgoIntl, useIntervalFn } from '@vueuse/core'
import { computed, shallowRef, watch } from 'vue'
import TextDetail from '@/components/TextDetail.vue'

import { useUiClock } from '@/composables/useUiClock'
import { locale, t } from '@/i18n'
import { formatDateTime, parseTimestamp } from '@/utils/date'

const props = defineProps<{
  value: string | null
}>()

const clock = useUiClock()
const now = shallowRef(Date.now())
const timestamp = computed(() => props.value ? parseTimestamp(props.value) ?? Number.NaN : Number.NaN)
const shortTimeUnits: Record<string, string> = { sec: 's', min: 'min', hr: 'h', day: 'd' }
const { resume, pause } = useIntervalFn(() => {
  now.value = Date.now()
  if (now.value - timestamp.value >= 60_000)
    pause()
}, 1000, { immediate: false })

watch(timestamp, (value) => {
  now.value = Date.now()
  if (Number.isFinite(value) && now.value - value < 60_000)
    resume()
  else
    pause()
}, { immediate: true })

const displayValue = computed(() => {
  if (!Number.isFinite(timestamp.value))
    return ''
  const current = Math.max(clock.value.getTime(), now.value)
  if (current - timestamp.value < 1000)
    return t('common.time.justNow')
  return formatTimeAgoIntl(new Date(timestamp.value), {
    locale: locale.value,
    relativeTimeFormatOptions: { numeric: 'auto', style: 'short' },
    joinParts(parts) {
      return parts.map((part) => {
        if (locale.value !== 'en' || part.type !== 'literal')
          return part.value
        return part.value.replace(/\s+(sec|min|hr|day)s?\b\.?/g, (_, unit: string) => ` ${shortTimeUnits[unit] ?? unit}`)
      }).join('')
    },
  }, current)
})
const fullValue = computed(() => props.value ? formatDateTime(props.value) : undefined)
</script>

<template>
  <TextDetail v-if="displayValue" :text="fullValue">
    <time :datetime="value ?? undefined">{{ displayValue }}</time>
  </TextDetail>
</template>
