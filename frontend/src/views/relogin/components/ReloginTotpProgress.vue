<script setup lang="ts">
import type { rotationProgress } from '../maintenance'
import { Check, CircleAlert, Clock3, LoaderCircle, Minus, X } from '@lucide/vue'
import { computed } from 'vue'
import { rotationSteps, rotationTime } from '../maintenance'

const props = defineProps<{
  rotation: NonNullable<ReturnType<typeof rotationProgress>>
  now: number
  message?: string
}>()

const styles = {
  succeeded: { label: '已完成', icon: Check, tone: 'text-cp-success-text', fill: 'bg-cp-success-container' },
  running: { label: '执行中', icon: LoaderCircle, tone: 'text-cp-info-text', fill: 'bg-cp-info-container' },
  failed: { label: '失败', icon: X, tone: 'text-cp-error-text', fill: 'bg-cp-error-container' },
  uncertain: { label: '待核实', icon: CircleAlert, tone: 'text-cp-warning-text', fill: 'bg-cp-warning-container' },
  cancelled: { label: '已取消', icon: X, tone: 'text-cp-text-secondary', fill: 'bg-cp-fill-tertiary' },
  skipped: { label: '已跳过', icon: Minus, tone: 'text-cp-text-secondary', fill: 'bg-cp-fill-tertiary' },
  waiting: { label: '未执行', icon: null, tone: 'text-cp-text-secondary', fill: 'border border-cp-border' },
}
const steps = computed(() => {
  const { progress, index, state } = props.rotation
  return rotationSteps.map(({ key, label }, i) => {
    let status: keyof typeof styles = 'waiting'
    if (key === 'disable_totp' && progress.disableSkipped)
      status = 'skipped'
    else if (i < index || (i === index && state === 'succeeded'))
      status = 'succeeded'
    else if (i === index && (state === 'running' || state === 'failed' || state === 'uncertain' || state === 'cancelled'))
      status = state
    return { key, label, status, style: styles[status] }
  })
})
</script>

<template>
  <section class="@container/rotation min-w-0 text-cp-sm" aria-label="2FA 更换进度">
    <div class="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
      <strong role="status" :class="rotation.tone">{{ rotation.label }}</strong>
      <span class="inline-flex items-center gap-1.5 text-cp-xs tabular-nums text-cp-text-secondary" role="timer">
        <Clock3 class="size-3.5" aria-hidden="true" />{{ rotationTime(rotation.progress, now) }}
      </span>
    </div>
    <ol class="rotation-track mt-3 grid list-none p-0">
      <li
        v-for="(step, index) in steps" :key="step.key"
        class="relative flex min-w-0 items-center gap-2" :class="step.style.tone"
        :aria-current="step.status === 'running' ? 'step' : undefined"
        :aria-label="`${step.label}，${step.style.label}`"
      >
        <span class="grid size-6 shrink-0 place-items-center rounded-full text-cp-xs font-semibold tabular-nums" :class="step.style.fill" aria-hidden="true">
          <component :is="step.style.icon" v-if="step.style.icon" :stroke-width="2.5" class="size-4" :class="{ 'motion-safe:animate-spin': step.status === 'running' }" />
          <template v-else>
            {{ index + 1 }}
          </template>
        </span>
        <span :class="{ 'font-semibold': step.status === 'running' }">{{ step.label }}<span v-if="step.status === 'skipped'" class="ml-1 text-cp-xs">已跳过</span></span>
        <span v-if="index !== steps.length - 1" class="connector absolute" :class="index < rotation.index ? 'bg-cp-success-border' : 'bg-cp-border-secondary'" aria-hidden="true" />
      </li>
    </ol>
    <p v-if="message && ['failed', 'uncertain', 'cancelled'].includes(rotation.state)" class="mt-3 break-words text-cp-sm" :class="rotation.tone">
      {{ message }}
    </p>
  </section>
</template>

<style scoped>
.rotation-track {
  grid-template-columns: repeat(4, minmax(0, 1fr));
}
.rotation-track li {
  flex-direction: column;
  text-align: center;
}
.connector {
  top: 12px;
  left: calc(50% + 18px);
  width: calc(100% - 36px);
  height: 1px;
}
@container rotation (max-width: 510px) {
  .rotation-track {
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
  }
  .rotation-track li {
    flex-direction: row;
    text-align: start;
  }
  .connector {
    top: 26px;
    left: 12px;
    width: 1px;
    height: calc(100% - 16px);
  }
}
</style>
