<script setup lang="ts">
import type { EnrollmentEntry } from '../enrollment-plan'
import type { EnrollmentCondition, ReloginBatchResult } from '@/api/modules/relogin'
import { CalendarClock, Gauge, Play, Save } from '@lucide/vue'
import { computed, onMounted, ref, shallowRef, watch } from 'vue'
import { getQualityTemplates } from '@/api/modules/quality-ops'
import { saveBatchEnrollmentPlans, saveEnrollmentPlan, saveImportedPlans } from '@/api/modules/relogin'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { toast } from '@/components/base/BaseToast'
import { useAccountGroupCatalog } from '@/composables/useAccountGroupCatalog'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import AccountSetupFields from '../../accounts/components/AccountCreateModal/AccountSetupFields.vue'
import { accountCreateEgress, accountImportQualityTemplate, accountImportSettings, accountProxyError, emptyAccountCreateForm } from '../../accounts/components/AccountCreateModal/model'
import { prefillAccountTemplate } from '../../accounts/components/AccountCreateModal/template'
import { sameRule } from '../enrollment-plan'
import EnrollmentQuotaRuleFields from './EnrollmentQuotaRuleFields.vue'
import EnrollmentTimePicker from './EnrollmentTimePicker.vue'

const props = defineProps<{ row?: EnrollmentEntry, revisions?: Record<string, number>, batchRows?: EnrollmentEntry[], paused: boolean }>()
const emit = defineEmits<{ close: [], changed: [results?: ReloginBatchResult[]] }>()
const open = ref(true)
const plan = props.row?.enrollmentPlan
const firstPlan = props.batchRows?.[0]?.enrollmentPlan
const executionPlan = plan ?? (firstPlan && props.batchRows?.every(row =>
  row.enrollmentPlan?.state === firstPlan.state
  && row.enrollmentPlan?.when === firstPlan.when
  && sameRule(row.enrollmentPlan?.quotaRule, firstPlan.quotaRule),
)
  ? firstPlan
  : undefined)
const batchRevisions = props.batchRows ? Object.fromEntries(props.batchRows.map(row => [row.id, row.revision])) : null
const settingsMode = ref<'keep' | 'replace'>('keep')
const settingsOptions = [{ value: 'keep', label: '保留各账号已有设置' }, { value: 'replace', label: '统一修改入池设置' }]
const needsNewSettings = props.batchRows?.some(row => !row.enrollmentPlan && row.poolStatus === 'absent' && row.poolAccountIds.length === 0) ?? false
const showSettings = computed(() => !batchRevisions || settingsMode.value === 'replace' || needsNewSettings)
const batchResults = shallowRef<ReloginBatchResult[] | null>(null)
const batchFailures = computed(() => batchResults.value?.filter(row => !row.success) ?? [])
const canCancel = props.batchRows?.some(row => ['scheduled', 'waiting_quota', 'quota_triggered'].includes(row.enrollmentPlan?.state ?? '')) ?? false
function resultLabel(id: string) {
  const row = props.batchRows?.find(row => row.id === id)
  return row?.displayName || row?.email || id
}
const route = props.row?.credentialEgress
const initialForm = {
  ...emptyAccountCreateForm(),
  provider: 'openai' as const,
  proxyMode: 'preserve',
  credentialProxyId: route?.source === 'credential' ? route.proxyId ?? undefined : undefined,
}
let restored = plan ? prefillAccountTemplate(initialForm, { id: plan.template?.id ?? '', revision: plan.template?.revision ?? 0, config: plan.config }) : initialForm
if (plan) {
  // Immediate enrollment stores the settings but not the template selection.
  if (!plan.template)
    restored = prefillAccountTemplate(restored, null)
  restored.customName = plan.customName ?? ''
  restored.purchaseAmount = plan.purchaseCost?.amountCny ?? ''
  restored.salePrice = plan.purchaseCost?.salePriceCnyPerUsd ?? ''
  restored.purchaseCycleStart = plan.purchaseCost?.cycleStart ?? ''
  restored.qualityTemplate = plan.qualityTemplate ? { ...plan.qualityTemplate, name: '已保存的监测模板' } : null
}
const form = ref(restored)
onMounted(async () => {
  if (!plan?.qualityTemplate)
    return
  try {
    const templates = await getQualityTemplates({ silent: true })
    const current = templates.find(item => item.id === plan.qualityTemplate?.id && item.revision === plan.qualityTemplate.revision)
    if (current && form.value.qualityTemplate?.id === current.id && form.value.qualityTemplate.revision === current.revision)
      form.value.qualityTemplate = current
  }
  catch { /* Keep the saved selection if the catalog cannot be read. */ }
})
const waitingQuota = executionPlan?.state === 'waiting_quota' || executionPlan?.state === 'quota_triggered'
const mode = ref<'draft' | 'now' | 'scheduled' | 'quota'>(waitingQuota ? 'quota' : executionPlan?.state === 'scheduled' ? 'scheduled' : 'draft')
const needsReselection = [props.row, ...(props.batchRows ?? [])].some(row => row?.enrollmentPlan?.quotaRule && (!row.enrollmentPlan.quotaAccountLabel || !row.enrollmentPlan.quotaMonitorBinding))
const quotaAccountId = ref(needsReselection ? undefined : executionPlan?.quotaRule?.accountId)
const monitorBinding = ref(needsReselection ? undefined : executionPlan?.quotaMonitorBinding ?? undefined)
const quotaUsedPercent = ref(executionPlan?.quotaRule?.usedPercent ?? 80)
const weekly = ref(!executionPlan?.quotaRule || executionPlan.quotaRule.usedPercent != null)
const conditions = ref<EnrollmentCondition[]>([...(executionPlan?.quotaRule?.conditions ?? [])])
const modes = [{ value: 'draft', label: '仅保存', icon: Save }, { value: 'now', label: '立即执行', icon: Play }, { value: 'scheduled', label: '定时执行', icon: CalendarClock }, { value: 'quota', label: '按条件触发', icon: Gauge }]
const initialWhen = executionPlan?.state === 'scheduled' && executionPlan.when ? formatDateTime(executionPlan.when).slice(0, 16).replace(' ', 'T') : ''
const when = ref(initialWhen)
const fields = ref<InstanceType<typeof AccountSetupFields>>()
const { groups, loading } = useAccountGroupCatalog()
const busy = shallowRef(false)
const error = shallowRef('')
watch([mode, when, quotaAccountId, quotaUsedPercent, weekly, conditions], () => {
  error.value = ''
})
const proxyError = computed(() => accountProxyError(form.value))
const submitLabel = computed(() => mode.value === 'quota' ? '保存触发规则' : mode.value === 'scheduled' ? (executionPlan?.state === 'scheduled' ? '保存改期' : '确认定时') : mode.value === 'now' ? '立即执行' : '保存草稿')

async function submit(cancel = false) {
  if (busy.value || batchResults.value)
    return
  busy.value = true
  error.value = ''
  try {
    if (cancel) {
      if (batchRevisions) {
        await submitBatch({ revisions: batchRevisions, mode: 'cancel', keepExistingSettings: true })
        return
      }
      if (!props.row)
        return
      await saveEnrollmentPlan({ id: props.row.id, revision: props.row.revision, mode: 'cancel' })
    }
    else {
      const time = mode.value === 'scheduled' ? new Date(initialWhen === when.value && executionPlan?.when ? executionPlan.when : when.value).getTime() : null
      if (time !== null && (!Number.isFinite(time) || time <= Date.now() || formatDateTime(time).slice(0, 16).replace(' ', 'T') !== when.value))
        throw new Error('请选择晚于现在的执行时间')
      if (mode.value === 'quota') {
        if (!quotaAccountId.value || !monitorBinding.value)
          throw new Error('请选择监控账号')
        if (!weekly.value && !conditions.value.length)
          throw new Error('请至少选择一个触发条件')
        if (weekly.value && (!Number.isInteger(quotaUsedPercent.value) || quotaUsedPercent.value < 1 || quotaUsedPercent.value > 100))
          throw new Error('周额度阈值必须为 1 至 100%')
      }
      if (showSettings.value && (proxyError.value || await fields.value?.validate() === false))
        throw new Error(proxyError.value || '请检查账号设置')
      const config = () => ({
        ...(form.value.importTemplate ? { template: { id: form.value.importTemplate.id, revision: form.value.importTemplate.revision } } : {}),
        newAccount: {
          settings: accountImportSettings(form.value),
          outboundProxyId: accountCreateEgress(form.value, true).outboundProxyId || undefined,
          qualityTemplate: accountImportQualityTemplate(form.value),
        },
      })
      const execution = {
        mode: mode.value,
        when: time === null ? null : new Date(time).toISOString(),
        ...(mode.value === 'quota'
          ? {
              quotaRule: {
                accountId: quotaAccountId.value!,
                monitorBinding: monitorBinding.value!,
                ...(weekly.value ? { usedPercent: quotaUsedPercent.value } : {}),
                ...(conditions.value.length ? { conditions: conditions.value } : {}),
              },
            }
          : {}),
      }
      if (batchRevisions) {
        await submitBatch({ revisions: batchRevisions, ...execution, ...(showSettings.value ? config() : {}), keepExistingSettings: settingsMode.value === 'keep' })
        return
      }
      else if (props.revisions) {
        const results = await saveImportedPlans({ revisions: props.revisions, ...execution, ...config() })
        const saved = results.filter(row => row.success).length
        const firstError = results.find(row => !row.success)?.message
        const action = { draft: '已保存草稿', now: '已加入重登队列', scheduled: '已安排定时入池', quota: '已保存触发规则' }[mode.value]
        const summary = `${saved} 个账号${action}${firstError ? `，${results.length - saved} 个未安排：${firstError}` : ''}`
        if (firstError)
          toast.warning(summary)
        else
          toast.success(summary)
      }
      else if (props.row) {
        await saveEnrollmentPlan({ id: props.row.id, revision: props.row.revision, ...execution, ...config() })
      }
    }
    emit('changed')
    open.value = false
  }
  catch (cause) { error.value = errorMessage(cause) }
  finally { busy.value = false }
}

async function submitBatch(command: Parameters<typeof saveBatchEnrollmentPlans>[0]) {
  const results = await saveBatchEnrollmentPlans(command)
  batchResults.value = results
  const saved = results.filter(row => row.success).length
  const failed = results.length - saved
  const summary = `${saved} 个账号已${command.mode === 'cancel' ? '取消安排' : '更新安排'}${failed ? `，${failed} 个未完成` : ''}`
  if (failed)
    toast.warning(summary)
  else
    toast.success(summary)
  emit('changed', results)
  if (!failed)
    open.value = false
}
</script>

<template>
  <BaseModal v-model="open" :title="batchRows ? `批量安排 · ${batchRows.length} 个账号` : revisions ? `安排入池 · ${Object.keys(revisions).length} 个账号` : '安排入池'" :description="row?.email" size="lg" :dismissible="!busy" @after-leave="emit('close')">
    <section v-if="!batchResults" class="mb-5 grid min-w-0 gap-3 border-b border-cp-border-secondary pb-5">
      <h3 class="m-0 text-cp-sm font-semibold">
        执行方式
      </h3>
      <div class="min-w-0 overflow-x-auto">
        <BaseSegmented v-model="mode" class="max-sm:w-full max-sm:[&>button]:px-1 [&_svg]:hidden sm:[&_svg]:block" label="执行方式" :options="modes" :disabled="busy" size="sm" />
      </div>
      <EnrollmentQuotaRuleFields v-if="mode === 'quota'" v-model:account-id="quotaAccountId" v-model:monitor-binding="monitorBinding" v-model:used-percent="quotaUsedPercent" v-model:weekly="weekly" v-model:conditions="conditions" :initial-label="quotaAccountId === executionPlan?.quotaRule?.accountId ? executionPlan?.quotaAccountLabel ?? undefined : undefined" :disabled="busy" />
      <span v-if="mode === 'quota' && needsReselection && !quotaAccountId" class="text-cp-sm text-cp-warning">原监控账号已移除或身份已变化，请重新选择</span>
      <EnrollmentTimePicker v-if="mode === 'scheduled'" v-model="when" :disabled="busy" />
    </section>
    <div v-if="batchRows && !batchResults" class="mb-4 grid gap-2">
      <span id="batch-plan-settings-label" class="text-cp-sm font-semibold">入池设置</span>
      <BaseSelect v-model="settingsMode" :options="settingsOptions" :disabled="busy" aria-labelledby="batch-plan-settings-label" />
      <p v-if="settingsMode === 'keep' && needsNewSettings" class="m-0 text-cp-sm text-cp-text-secondary">
        下方设置仅用于尚未保存入池设置的账号。
      </p>
    </div>
    <AccountSetupFields v-if="showSettings && !batchResults" ref="fields" v-model="form" hide-provider preserve-egress :groups="groups" :groups-loading="loading" :disabled="busy" :proxy-error="proxyError" />
    <div v-if="batchFailures.length" class="grid gap-3" role="alert">
      <p class="m-0 text-cp-sm">
        已完成的账号已取消勾选。以下账号未完成，请关闭窗口核对后重新安排。
      </p>
      <ul class="m-0 max-h-72 list-none space-y-2 overflow-y-auto p-0 text-cp-sm">
        <li v-for="result in batchFailures" :key="result.id" class="break-words">
          <span class="font-medium">{{ resultLabel(result.id) }}</span>：{{ result.message }}
        </li>
      </ul>
    </div>
    <template #footer>
      <div class="flex w-full min-w-0 flex-wrap items-center justify-end gap-2">
        <p v-if="error || (paused && mode === 'now')" class="m-0 w-full text-cp-sm text-cp-error" role="alert">
          {{ error || '队列已暂停' }}
        </p>
        <BaseButton v-if="!batchResults && (canCancel || plan?.state === 'scheduled' || waitingQuota)" class="mr-auto" :disabled="busy" @click="submit(true)">
          {{ batchRows ? '批量取消安排' : waitingQuota ? '取消规则' : '取消定时' }}
        </BaseButton>
        <BaseButton :disabled="busy" @click="open = false">
          关闭
        </BaseButton>
        <BaseButton v-if="!batchResults" variant="primary" :loading="busy" :disabled="paused && mode === 'now'" @click="submit()">
          {{ submitLabel }}
        </BaseButton>
      </div>
    </template>
  </BaseModal>
</template>
