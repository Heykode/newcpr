<script setup lang="ts">
import type { EmailInputAction, ReloginEntry } from '@/api/modules/relogin'
import { RotateCw, Send, X } from '@lucide/vue'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { submitReloginEmail } from '@/api/modules/relogin'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import { errorMessage } from '@/utils/async'

const props = defineProps<{ row: ReloginEntry, now: number }>()
const emit = defineEmits<{ changed: [] }>()
const code = ref('')
const failure = ref('')
const pending = ref<EmailInputAction | null>(null)
const submitted = ref('')
const submittedAction = ref<EmailInputAction | null>(null)
const challenge = computed(() => props.row.emailVerification)
const key = computed(() => `${props.row.id}:${challenge.value?.challengeId ?? ''}`)
const remaining = computed(() => Math.max(0, Math.ceil((Date.parse(challenge.value?.expiresAt ?? '') - props.now) / 1000)))
const disabled = computed(() => !!pending.value || submitted.value === key.value || challenge.value?.state !== 'waiting' || !remaining.value)
const notices = {
  required: '待邮箱验证码',
  incorrect: '验证码错误，请重输',
  resent: '重发请求已接受',
  resend_limited: '重发受限，请稍后重试',
  mailbox_unavailable: '自动收码不可用，请手动输入',
  mailbox_timeout: '自动收码超时，请手动输入',
}
const actions = [
  { action: 'email_otp', label: '提交邮箱验证码', icon: Send },
  { action: 'resend_email', label: '重发邮箱验证码', icon: RotateCw },
  { action: 'cancel', label: '取消邮箱验证', icon: X },
] as const
const label = computed(() => {
  if (!remaining.value)
    return '邮箱验证已超时'
  const action = pending.value ?? (submitted.value === key.value ? submittedAction.value : null)
  if (action === 'cancel')
    return '正在取消'
  if (challenge.value?.state === 'resending' || action === 'resend_email')
    return '正在重发'
  if (challenge.value?.state === 'verifying' || submitted.value === key.value)
    return '正在验证'
  return challenge.value ? notices[challenge.value.notice] : ''
})
watch(key, () => {
  code.value = ''
  failure.value = ''
  pending.value = null
  submitted.value = ''
  submittedAction.value = null
}, { flush: 'sync' })
watch(() => challenge.value?.state, (state) => {
  if (state !== 'waiting')
    code.value = ''
})
let alive = true
onBeforeUnmount(() => {
  alive = false
  code.value = ''
})
async function send(action: EmailInputAction) {
  const current = challenge.value
  if (!current || disabled.value || (action === 'email_otp' && !/^\d{6}$/.test(code.value.trim())))
    return
  const owner = key.value
  pending.value = action
  failure.value = ''
  try {
    await submitReloginEmail({ id: props.row.id, challengeId: current.challengeId, action, ...(action === 'email_otp' ? { code: code.value.trim() } : {}) })
    if (alive && key.value === owner) {
      submitted.value = owner
      submittedAction.value = action
      code.value = ''
    }
  }
  catch (error) {
    if (alive && key.value === owner)
      failure.value = errorMessage(error, '验证码操作失败')
  }
  finally {
    if (alive) {
      if (key.value === owner)
        pending.value = null
      emit('changed')
    }
  }
}
</script>

<template>
  <div v-if="challenge" class="my-2 grid min-w-0 gap-1.5" :aria-label="`${row.email} 邮箱验证`">
    <div class="flex flex-wrap items-center gap-x-2 text-cp-sm text-cp-warning-text" role="status">
      <span>{{ label }}</span>
      <span v-if="remaining" class="tabular-nums">{{ remaining }}s</span>
      <span v-if="challenge.automatic && challenge.state === 'waiting' && !disabled" class="text-cp-text-secondary">自动收码中</span>
    </div>
    <div class="flex min-w-0 flex-wrap items-center gap-1">
      <BaseInput v-model="code" class="w-32 min-w-0" :aria-label="`${row.email} 邮箱验证码`" placeholder="6 位邮箱验证码" inputmode="numeric" autocomplete="one-time-code" :maxlength="6" :disabled="disabled" @keydown.enter.prevent="send('email_otp')" />
      <BasePopover v-for="item in actions" :key="item.action" trigger="hover" role="tooltip" placement="top">
        <template #trigger>
          <BaseIconButton :label="item.label" :variant="item.action === 'email_otp' ? 'primary' : 'ghost'" :loading="pending === item.action" :disabled="disabled || (item.action === 'email_otp' && !/^\d{6}$/.test(code.trim()))" @click="send(item.action)">
            <component :is="item.icon" class="size-4" />
          </BaseIconButton>
        </template>
        <span class="block p-2 text-cp-sm">{{ item.label }}</span>
      </BasePopover>
    </div>
    <p v-if="failure" role="alert" class="break-words text-cp-sm text-cp-error-text">
      {{ failure }}
    </p>
  </div>
</template>
