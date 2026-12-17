<script setup lang="ts">
import type { EnrollmentEntry } from '../enrollment-plan'
import { formatDateTime } from '@/utils/date'
import { enrollmentLabels, ruleSummary } from '../enrollment-plan'

defineProps<{ row: EnrollmentEntry }>()
</script>

<template>
  <div class="grid min-w-0 gap-1 text-cp-sm" aria-live="polite">
    <strong class="font-medium" :class="row.enrollmentPlan?.state === 'failed' ? 'text-cp-error' : row.enrollmentPlan?.state === 'verification' ? 'text-cp-warning' : 'text-cp-text'">
      {{ row.enrollmentPlan ? enrollmentLabels[row.enrollmentPlan.state] : '待安排' }}
    </strong>
    <span v-if="row.enrollmentPlan?.quotaRule" class="text-cp-xs break-words text-cp-text-secondary">
      {{ row.enrollmentPlan.quotaAccountLabel || '监控账号' }} · {{ ruleSummary(row.enrollmentPlan.quotaRule, row.enrollmentPlan.quotaTriggerReason) }}
    </span>
    <time v-if="row.enrollmentPlan?.quotaTriggeredAt" class="text-cp-xs tabular-nums text-cp-text-secondary" :datetime="row.enrollmentPlan.quotaTriggeredAt">
      {{ formatDateTime(row.enrollmentPlan.quotaTriggeredAt) }} 触发
    </time>
    <span v-if="row.enrollmentPlan?.state === 'waiting_quota' && row.status === 'pending' && row.message && !['等待触发条件', '等待周额度达到阈值'].includes(row.message)" class="text-cp-xs text-cp-text-secondary">
      {{ row.message }}
    </span>
    <time v-if="row.enrollmentPlan?.state === 'scheduled' && row.enrollmentPlan.when" class="text-cp-xs tabular-nums text-cp-text-secondary" :datetime="row.enrollmentPlan.when">
      {{ formatDateTime(row.enrollmentPlan.when).slice(0, 16) }}
    </time>
  </div>
</template>
