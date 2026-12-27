<script setup lang="ts">
import type { RuntimeUnitFields } from '../composables/useRuntimeUnits'
import type { OverloadWaitAction, RequestTuning } from '@/api/modules/settings'
import { ChevronDown, Gauge, LocateFixed, Timer, Zap } from '@lucide/vue'
import { computed, onScopeDispose, ref } from 'vue'
import { defaultRequestLocation, probeDirectLocation } from '@/api/modules/proxies'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCard from '@/components/base/BaseCard.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseForm from '@/components/base/BaseForm/index.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseInputTag from '@/components/base/BaseInputTag.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import RequestLocationFields from '@/components/RequestLocationFields.vue'
import { t } from '@/i18n'
import { settingsLimits } from '../constants'

defineProps<{ disabled?: boolean, units: RuntimeUnitFields }>()
const maxConcurrentPerAccount = defineModel<string>('maxConcurrentPerAccount', { required: true })
const maxRpmPerAccount = defineModel<string>('maxRpmPerAccount', { required: true })
const openaiGuardianReservedConcurrency = defineModel<string>('openaiGuardianReservedConcurrency', { required: true })
const refreshMarginSeconds = defineModel<string>('refreshMarginSeconds', { required: true })
const refreshConcurrency = defineModel<string>('refreshConcurrency', { required: true })
const sessionAffinityTtlHours = defineModel<string>('sessionAffinityTtlHours', { required: true })
const migrateSessionOnAccountLoss = defineModel<boolean>('migrateSessionOnAccountLoss', { required: true })
const accountAffinity = defineModel<string>('accountAffinity', { required: true })
const requestTuning = defineModel<RequestTuning>('requestTuning', { required: true })
const overloadWaitAction = defineModel<OverloadWaitAction>('overloadWaitAction', { required: true })
const overloadRetryDelaysSeconds = defineModel<string[]>('overloadRetryDelaysSeconds', { required: true })
const overloadOptions = computed(() => [
  {
    value: 'return_error',
    label: t('settings.concurrency.returnError'),
    description: t('settings.concurrency.overload.returnHelp'),
  },
  {
    value: 'switch_account',
    label: t('settings.concurrency.trySwitch'),
    description: t('settings.concurrency.overload.switchHelp'),
  },
  {
    value: 'retry_same_account',
    label: t('settings.concurrency.overload.retry'),
    description: t('settings.concurrency.overload.retryHelp'),
  },
])
const advancedOpen = ref(false)
const location = computed({
  get: () => requestTuning.value.openaiRequestLocation ?? defaultRequestLocation(),
  set: (value) => { requestTuning.value.openaiRequestLocation = value },
})
const detectingLocation = ref(false)
const locationMessage = ref('')
let locationController: AbortController | undefined
onScopeDispose(() => locationController?.abort())
async function detectLocation() {
  if (detectingLocation.value)
    return
  const controller = new AbortController()
  locationController = controller
  const before = JSON.stringify(requestTuning.value.openaiRequestLocation)
  detectingLocation.value = true
  locationMessage.value = ''
  try {
    const result = await probeDirectLocation({ signal: controller.signal })
    if (controller.signal.aborted)
      return
    if (result.location?.status === 'detected') {
      if (JSON.stringify(requestTuning.value.openaiRequestLocation) !== before) {
        locationMessage.value = '地区已编辑，请重新检测'
        return
      }
      location.value = result.location.location
      requestTuning.value.openaiLocationOverrideEnabled = true
      locationMessage.value = '已填入检测结果，保存设置后生效'
    }
    else {
      locationMessage.value = result.location?.status === 'conflict'
        ? 'IPv4 与 IPv6 的时区不一致，请手动选择'
        : result.location?.status === 'failed' ? result.location.message : result.message
    }
  }
  catch {
    if (!controller.signal.aborted)
      locationMessage.value = '出口位置检测失败'
  }
  finally {
    detectingLocation.value = false
  }
}
type NumericTuningKey = {
  [Key in keyof RequestTuning]: RequestTuning[Key] extends number ? Key : never
}[keyof RequestTuning]
function tuningNumber(key: NumericTuningKey, scale = 1) {
  const retryLimit = key === 'maxSameAccountRetries' || key === 'maxAccountSwitches' || key === 'maxRequestAttempts' || key === 'maxRetryAfterSeconds'
  return computed({
    get: () => Number.isNaN(requestTuning.value[key]) ? '' : String(requestTuning.value[key] / scale),
    set: (value: string) => {
      if (retryLimit && value.trim() === '') {
        requestTuning.value[key] = Number.NaN
        return
      }
      const parsed = Number(value) * scale
      if (Number.isFinite(parsed))
        requestTuning.value[key] = parsed
    },
  })
}
const tuningValues = {
  maxWaitingPerKey: tuningNumber('maxWaitingPerKey'),
  keyQueueTimeoutSeconds: tuningNumber('keyQueueTimeoutSeconds'),
  maxAccountSwitches: tuningNumber('maxAccountSwitches'),
  maxSameAccountRetries: tuningNumber('maxSameAccountRetries'),
  maxRequestAttempts: tuningNumber('maxRequestAttempts'),
  websocketMaxRetries: tuningNumber('websocketMaxRetries'),
  websocketFailureThreshold: tuningNumber('websocketFailureThreshold'),
  rateLimitCooldownSeconds: tuningNumber('rateLimitCooldownSeconds'),
  maxRetryAfterSeconds: tuningNumber('maxRetryAfterSeconds'),
  maxWaitingPerAccount: tuningNumber('maxWaitingPerAccount'),
  accountQueueTimeoutSeconds: tuningNumber('accountQueueTimeoutSeconds'),
}
</script>

<template>
  <BaseCard
    title="通用与 Codex 配置"
    description="配置请求节奏、并发、重试、账号切换和 Codex 连接参数。"
  >
    <BaseForm class="max-w-6xl sm:grid-cols-2 sm:items-end">
      <BaseFormItem prop="accountAffinity" label="账号亲和模式" description="适用于 Codex、xAI 与 Antigravity">
        <BaseSegmented
          v-model="accountAffinity"
          class="w-full [&>button]:px-2"
          label="账号亲和模式"
          :disabled="disabled"
          :options="[{ label: '严格', value: 'strict' }, { label: '优先', value: 'preferred' }]"
        />
      </BaseFormItem>
      <BaseFormItem prop="migrateSessionOnAccountLoss" :label="t('settings.affinity.accountLoss')">
        <template #label-extra>
          <HelpPopover :label="t('settings.affinity.migrationTitle')" :content="[t('settings.affinity.migrationScope'), t('settings.affinity.accountLossHelp'), t('settings.affinity.blockMigrationHelp')].join('\n\n')" />
        </template>
        <BaseSegmented
          :model-value="migrateSessionOnAccountLoss ? 'allow' : 'block'" :disabled="disabled"
          :label="t('settings.affinity.accountLoss')" :options="[{ label: t('settings.affinity.autoMigrate'), value: 'allow' }, { label: t('settings.affinity.blockMigration'), value: 'block' }]"
          @update:model-value="migrateSessionOnAccountLoss = $event === 'allow'"
        />
      </BaseFormItem>
      <BaseFormItem prop="sessionAffinityTtlHours" label="会话账号绑定时长（小时）">
        <BaseInput
          v-model="sessionAffinityTtlHours"
          aria-label="会话账号绑定时长（小时）"
          :disabled="disabled"
          type="number"
          v-bind="settingsLimits.sessionAffinityTtlHours"
          step="1"
        />
      </BaseFormItem>
      <BaseFormItem
        prop="maxConcurrentPerAccount" label="单账号默认最大并发"
        description="账号未单独设置时使用的并发上限"
      >
        <BaseInput
          v-model="maxConcurrentPerAccount"
          aria-label="单账号默认最大并发"
          type="number"
          v-bind="settingsLimits.maxConcurrentPerAccount"
        />
      </BaseFormItem>

      <BaseFormItem prop="maxRpmPerAccount" :label="t('settings.concurrency.accountRpm.label')">
        <template #label-extra>
          <HelpPopover :label="t('settings.concurrency.accountRpm.label')" :content="t('settings.concurrency.accountRpm.help')" />
        </template>
        <BaseInput
          v-model="maxRpmPerAccount"
          :aria-label="t('settings.concurrency.accountRpm.label')"
          :disabled="disabled"
          type="number"
          v-bind="settingsLimits.maxRpmPerAccount"
          step="1"
        >
          <template #suffix>
            RPM
          </template>
        </BaseInput>
      </BaseFormItem>
      <BaseFormItem
        prop="openaiGuardianReservedConcurrency" label="Guardian 独立并发"
        description="每个账号额外的审批名额，不占普通并发；0 为共用普通并发"
      >
        <template #label-extra>
          <HelpPopover :label="t('settings.concurrency.autoReview.helpTitle')" :content="[t('settings.scheduling.autoReviewSlotsHelp'), t('settings.scheduling.autoReviewQueueHelp')].join('\n\n')" />
        </template>
        <BaseInput
          v-model="openaiGuardianReservedConcurrency"
          aria-label="Guardian 独立并发"
          type="number"
          v-bind="settingsLimits.openaiGuardianReservedConcurrency"
          step="1"
        >
          <template #prefix>
            <Gauge class="size-4" />
          </template>
        </BaseInput>
      </BaseFormItem>

      <BaseFormItem
        prop="refreshMarginSeconds" label="提前刷新秒数"
        description="Token 过期前多少秒触发刷新"
      >
        <BaseInput
          v-model="refreshMarginSeconds"
          aria-label="提前刷新秒数"
          type="number"
          v-bind="settingsLimits.refreshMarginSeconds"
        >
          <template #prefix>
            <Timer class="size-4" />
          </template>
          <template #suffix>
            秒
          </template>
        </BaseInput>
      </BaseFormItem>

      <BaseFormItem
        prop="refreshConcurrency" label="刷新并发数"
        description="同时刷新 Token 的最大请求数，减小可避免限流"
      >
        <BaseInput
          v-model="refreshConcurrency"
          aria-label="刷新并发数"
          type="number"
          v-bind="settingsLimits.refreshConcurrency"
        >
          <template #prefix>
            <Zap class="size-4" />
          </template>
        </BaseInput>
      </BaseFormItem>

      <BaseFormItem
        prop="requestIntervalMs" label="请求间隔（秒）"
        description="控制同一账号两次调度之间的最小等待时间"
      >
        <BaseInput
          :model-value="units.intervalSeconds.input.value" aria-label="请求间隔（秒）"
          step="any"
          type="number"
          @update:model-value="units.intervalSeconds.setInput"
        >
          <template #prefix>
            <Timer class="size-4" />
          </template>
        </BaseInput>
      </BaseFormItem>

      <BaseFormItem
        prop="responsesMaxDecompressedBodyBytes" label="请求解压上限（MiB）"
        description="gzip、deflate、zstd 展开后的最大正文，范围 1 字节–256 MiB"
      >
        <BaseInput
          :model-value="units.bodyMiB.input.value" aria-label="请求解压上限（MiB）"
          type="number"
          :min="settingsLimits.responsesMaxDecompressedBodyBytes.min / 1024 / 1024"
          :max="settingsLimits.responsesMaxDecompressedBodyBytes.max / 1024 / 1024"
          step="any"
          @update:model-value="units.bodyMiB.setInput"
        >
          <template #prefix>
            <Gauge class="size-4" />
          </template>
        </BaseInput>
      </BaseFormItem>
    </BaseForm>

    <div class="mt-5 border-t border-(--cp-border-color) pt-4">
      <div class="flex items-center justify-between gap-3">
        <h3 class="text-sm font-medium text-cp-text-secondary">
          请求位置覆盖
        </h3>
        <BaseSwitch v-model="requestTuning.openaiLocationOverrideEnabled" label="启用位置覆盖" show-label :disabled="disabled" />
      </div>
      <p class="mt-2 text-cp-xs text-cp-text-tertiary">
        覆盖 Codex 请求中的时区与位置字段，账号出站代理的自定义位置优先
      </p>
      <div class="mt-4 grid gap-4">
        <RequestLocationFields v-model="location" :form-prop="requestTuning.openaiLocationOverrideEnabled ? 'requestTuning.openaiRequestLocation' : undefined" :disabled="disabled || !requestTuning.openaiLocationOverrideEnabled" />
        <div>
          <BaseButton size="sm" :loading="detectingLocation" :disabled="disabled" @click="detectLocation">
            <template #icon>
              <LocateFixed :size="16" />
            </template>
            检测直连出口位置
          </BaseButton>
          <p v-if="locationMessage" class="mt-2 text-cp-xs text-cp-text-secondary" role="status">
            {{ locationMessage }}
          </p>
        </div>
      </div>
    </div>

    <div class="mt-5 border-t border-(--cp-border-color) pt-4">
      <h3 class="text-sm font-medium text-cp-text-secondary">
        下游 Key 并发排队
      </h3>
      <BaseForm class="mt-4 max-w-6xl sm:grid-cols-2">
        <BaseFormItem prop="requestTuning.maxWaitingPerKey" label="Key 最大等待人数（0 为关闭）">
          <BaseInput v-model="tuningValues.maxWaitingPerKey.value" aria-label="Key 最大等待人数" type="number" v-bind="settingsLimits.maxWaitingPerKey" step="1" />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.keyQueueTimeoutSeconds" label="Key 并发等待秒数">
          <BaseInput v-model="tuningValues.keyQueueTimeoutSeconds.value" aria-label="Key 并发等待秒数" type="number" v-bind="settingsLimits.keyQueueTimeoutSeconds" step="1" :disabled="requestTuning.maxWaitingPerKey === 0" />
        </BaseFormItem>
      </BaseForm>
    </div>

    <div class="mt-5 border-t border-(--cp-border-color) pt-4">
      <div class="flex items-center justify-between gap-3">
        <h3 class="text-sm font-medium text-cp-text-secondary">
          账号忙时等待（Codex / xAI / Antigravity）
        </h3>
        <BaseSwitch v-model="requestTuning.accountBusyWaitEnabled" label="账号忙时等待（Codex / xAI / Antigravity）" />
      </div>
      <BaseForm class="mt-4 max-w-6xl sm:grid-cols-2">
        <BaseFormItem prop="requestTuning.maxWaitingPerAccount" label="每账号等待请求数上限">
          <BaseInput
            v-model="tuningValues.maxWaitingPerAccount.value"
            aria-label="每账号等待请求数上限"
            type="number"
            v-bind="settingsLimits.maxWaitingPerAccount"
            step="1"
            :disabled="!requestTuning.accountBusyWaitEnabled"
          />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.accountQueueTimeoutSeconds" label="账号最长等待（秒）">
          <BaseInput
            v-model="tuningValues.accountQueueTimeoutSeconds.value"
            aria-label="账号最长等待（秒）"
            type="number"
            v-bind="settingsLimits.accountQueueTimeoutSeconds"
            step="1"
            :disabled="!requestTuning.accountBusyWaitEnabled"
          />
        </BaseFormItem>
      </BaseForm>
    </div>

    <div class="mt-4 grid gap-2">
      <div class="flex items-center gap-2">
        <BaseSwitch v-model="requestTuning.switchAccountOnQueueFailure" label="账号排队失败后尝试切换账号" show-label />
        <HelpPopover :label="t('settings.concurrency.queueFailureHelpTitle')" :content="[t('settings.concurrency.queueFailureAttempt'), t('settings.concurrency.queueFailureRestrictions')].join('\n\n')" />
      </div>
      <p class="text-cp-xs text-cp-text-secondary">
        {{ t('settings.concurrency.queueFailureHelp') }}。Key 和账号从各自首次入队独立计时，重试不重置账号预算，总请求期限优先。开关默认关闭；严格模式只在新账号准入成功后改绑。
      </p>
    </div>

    <div class="mt-5 border-t border-(--cp-border-color) pt-4">
      <button
        type="button"
        class="flex w-full items-center justify-between gap-3 pr-1 text-left text-sm font-medium text-cp-text-secondary"
        :aria-expanded="advancedOpen"
        @click="advancedOpen = !advancedOpen"
      >
        <span>{{ t('settings.concurrency.advancedRetry') }}</span>
        <ChevronDown class="size-4 shrink-0 motion-safe:transition-transform" :class="{ 'rotate-180': advancedOpen }" />
      </button>

      <BaseForm v-if="advancedOpen" :disabled="disabled" class="mt-4 max-w-6xl sm:grid-cols-2">
        <h3 class="m-0 text-sm font-medium text-cp-text-secondary sm:col-span-2">
          {{ t('settings.concurrency.retryGroup') }}
        </h3>
        <BaseFormItem prop="requestTuning.websocketMaxRetries" :label="t('settings.concurrency.wsRetries')" :description="t('settings.concurrency.wsRetriesHelp')">
          <BaseInput v-model="tuningValues.websocketMaxRetries.value" :aria-label="t('settings.concurrency.wsRetries')" type="number" v-bind="settingsLimits.websocketMaxRetries" />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.maxSameAccountRetries" :label="t('settings.concurrency.sameAccountRetries.label')" :description="t('settings.concurrency.sameAccountRetries.help')">
          <template #label-extra>
            <HelpPopover :label="t('settings.concurrency.sameAccountRetries.helpTitle')" :content="[t('settings.concurrency.sameAccountRetries.scope'), t('settings.concurrency.sameAccountRetries.exhausted')].join('\n\n')" />
          </template>
          <BaseInput v-model="tuningValues.maxSameAccountRetries.value" :aria-label="t('settings.concurrency.sameAccountRetries.label')" type="number" v-bind="settingsLimits.maxSameAccountRetries" step="1" />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.maxAccountSwitches" :label="t('settings.affinity.maxAccountSwitches')" :description="t('settings.affinity.switchLimitHelp')">
          <template #label-extra>
            <HelpPopover :label="t('settings.affinity.switchLimitTitle')" :content="t('settings.affinity.switchLimitExceptions')" />
          </template>
          <BaseInput v-model="tuningValues.maxAccountSwitches.value" :aria-label="t('settings.affinity.maxAccountSwitches')" type="number" v-bind="settingsLimits.maxAccountSwitches" />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.maxRequestAttempts" :label="t('settings.concurrency.routingAttempts')" :description="t('settings.concurrency.routingAttemptsHelp')">
          <BaseInput v-model="tuningValues.maxRequestAttempts.value" :aria-label="t('settings.concurrency.routingAttempts')" type="number" v-bind="settingsLimits.maxRequestAttempts" />
        </BaseFormItem>
        <BaseFormItem label="真实限流冷却时间" description="收到真实限流后等待多久，单位：秒">
          <BaseInput v-model="tuningValues.rateLimitCooldownSeconds.value" aria-label="真实限流冷却时间" type="number" />
        </BaseFormItem>
        <BaseFormItem prop="requestTuning.maxRetryAfterSeconds" :label="t('settings.concurrency.retryAfter.seconds')">
          <template #label-extra>
            <HelpPopover :label="t('settings.concurrency.retryAfter.label')" :content="[t('settings.concurrency.retryAfter.waitLimit'), t('settings.concurrency.retryAfter.independent'), t('settings.concurrency.retryAfter.zeroLimit'), t('settings.concurrency.retryAfter.switchConditions')].join('\n\n')" />
          </template>
          <BaseInput v-model="tuningValues.maxRetryAfterSeconds.value" :aria-label="t('settings.concurrency.retryAfter.seconds')" type="number" v-bind="settingsLimits.maxRetryAfterSeconds" step="1" />
        </BaseFormItem>
        <BaseFormItem :label="t('settings.concurrency.overload.label')" class="min-w-0">
          <template #label-extra>
            <HelpPopover wide :label="t('settings.concurrency.overload.helpTitle')" :content="[t('settings.concurrency.overload.scope'), ...overloadOptions.map(option => `${option.label}: ${option.description}`)].join('\n\n')" />
          </template>
          <BaseSegmented v-model="overloadWaitAction" :label="t('settings.concurrency.overload.label')" :options="overloadOptions" size="sm" />
        </BaseFormItem>
        <BaseFormItem prop="overloadRetryDelaysSeconds" :label="t('settings.concurrency.overload.delays')" class="min-w-0">
          <template #label-extra>
            <HelpPopover wide :label="t('settings.concurrency.overload.delaysTitle')" :content="[t('settings.concurrency.overload.delayScope'), t('settings.concurrency.overload.delayAdvice'), t('settings.concurrency.overload.delayOrder'), t('settings.concurrency.overload.delayCount'), t('settings.concurrency.overload.delayExample'), t('settings.concurrency.overload.delayEmpty'), t('settings.concurrency.overload.delayStop')].join('\n\n')" />
          </template>
          <BaseInputTag
            v-model="overloadRetryDelaysSeconds"
            :aria-label="t('settings.concurrency.overload.delays')"
            :placeholder="t('settings.concurrency.overload.placeholder')"
            inputmode="numeric"
            draggable clearable collapse-tags collapse-tags-tooltip
          >
            <template #suffix>
              {{ t('settings.units.seconds') }}
            </template>
          </BaseInputTag>
        </BaseFormItem>
        <h3 class="mb-0 mt-3 text-sm font-medium text-cp-text-secondary sm:col-span-2">
          原生 Codex 上游连接
        </h3>
        <BaseFormItem label="WebSocket 失败保护阈值" description="窗口内连续失败达到此次数后暂停，默认 3 次">
          <BaseInput v-model="tuningValues.websocketFailureThreshold.value" aria-label="WebSocket 失败保护阈值" type="number" />
        </BaseFormItem>
        <BaseFormItem label="WebSocket 失败统计窗口" description="单位：秒">
          <BaseInput :model-value="units.failureWindowSeconds.input.value" step="any" aria-label="WebSocket 失败统计窗口" type="number" @update:model-value="units.failureWindowSeconds.setInput" />
        </BaseFormItem>
        <BaseFormItem label="WebSocket 暂停时长" description="触发失败保护后暂停多久，单位：秒">
          <BaseInput :model-value="units.failureOpenSeconds.input.value" step="any" aria-label="WebSocket 暂停时长" type="number" @update:model-value="units.failureOpenSeconds.setInput" />
        </BaseFormItem>
      </BaseForm>
    </div>
  </BaseCard>
</template>
