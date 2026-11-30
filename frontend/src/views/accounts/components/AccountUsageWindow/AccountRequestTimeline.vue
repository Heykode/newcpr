<script setup lang="ts">
import type { AccountRequestBar } from './presenter'
import { shallowRef } from 'vue'

defineOptions({ inheritAttrs: false })

defineProps<{
  bars: AccountRequestBar[]
  label: string
  showDetails?: boolean
}>()

const selectedBar = shallowRef<string | null>(null)
</script>

<template>
  <div
    v-bind="$attrs"
    class="relative flex items-stretch gap-px overflow-hidden rounded-full"
    role="group"
    :aria-label="label"
  >
    <template v-for="bar in bars" :key="bar.key">
      <button
        v-if="showDetails"
        :aria-label="bar.title"
        type="button"
        class="relative min-w-0 flex-1 border-0 bg-cp-border-secondary p-0"
        @mouseenter="selectedBar = bar.key"
        @focus="selectedBar = bar.key"
        @click="selectedBar = bar.key"
      >
        <span
          class="absolute inset-x-0 bottom-0 bg-cp-green-solid"
          :style="{ height: bar.height }"
        />
      </button>
      <span
        v-else
        role="img"
        :aria-label="bar.title"
        class="relative min-w-0 flex-1 bg-cp-border-secondary"
      >
        <span
          class="absolute inset-x-0 bottom-0 bg-cp-green-solid"
          :style="{ height: bar.height }"
        />
      </span>
    </template>
  </div>
  <p v-if="showDetails && selectedBar" class="col-span-full m-0 text-cp-xs text-cp-text-secondary" aria-live="polite">
    {{ bars.find(bar => bar.key === selectedBar)?.title }}
  </p>
</template>
