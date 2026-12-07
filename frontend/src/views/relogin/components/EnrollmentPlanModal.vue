<script setup lang="ts">
import type { EnrollmentEntry } from '../enrollment-plan'
import { CalendarClock, Gauge, Play, Save } from '@lucide/vue'
import { computed, onMounted, ref, shallowRef, watch } from 'vue'
import { getQualityTemplates } from '@/api/modules/quality-ops'
import { saveEnrollmentPlan, saveImportedPlans } from '@/api/modules/relogin'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { toast } from '@/components/base/BaseToast'
import { useAccountGroupCatalog } from '@/composables/useAccountGroupCatalog'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import AccountSetupFields from '../../accounts/components/AccountCreateModal/AccountSetupFields.vue'
import { accountCreateEgress, accountImportQualityTemplate, accountImportSettings, accountProxyError, emptyAccountCreateForm } from '../../accounts/components/AccountCreateModal/model'
import { prefillAccountTemplate } from '../../accounts/components/AccountCreateModal/template'
import EnrollmentQuotaRuleFields from './EnrollmentQuotaRuleFields.vue'
import EnrollmentTimePicker from './EnrollmentTimePicker.vue'

const props = defineProps<{ row?: EnrollmentEntry, revisions?: Record<string, number>, paused: boolean }>()
const emit = defineEmits<{ close: [], changed: [] }>()
const open = ref(true)
const plan = props.row?.enrollmentPlan
const initialForm = { ...emptyAccountCreateForm(), provider: 'openai' as const }
const restored = plan ? prefillAccountTemplate(initialForm, { id: plan.template?.id ?? '', revision: plan.template?.revision ?? 0, config: plan.config }) : initialForm
if (plan) {
  if (!plan.template)
    restored.importTemplate = null
  restored.customName = plan.customName ?? ''
  restored.purchaseAmount = plan.purchaseCost?.amountCny ?? ''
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
const waitingQuota = plan?.state === 'waiting_quota' || plan?.state === 'quota_triggered'
const mode = ref<'draft' | 'now' | 'scheduled' | 'quota'>(waitingQuota ? 'quota' : plan?.state === 'scheduled' ? 'scheduled' : 'draft')
const quotaAccountId = ref(plan?.quotaRule?.accountId)
const quotaUsedPercent = ref(plan?.quotaRule?.usedPercent ?? 80)
const modes = [{ value: 'draft', label: '仅保存', icon: Save }, { value: 'now', label: '立即执行', icon: Play }, { value: 'scheduled', label: '定时执行', icon: CalendarClock }, { value: 'quota', label: '按额度触发', icon: Gauge }]
const initialWhen = plan?.state === 'scheduled' && plan.when ? formatDateTime(plan.when).slice(0, 16).replace(' ', 'T') : ''
const when = ref(initialWhen)
const fields = ref<InstanceType<typeof AccountSetupFields>>()
const { groups, loading } = useAccountGroupCatalog()
const busy = shallowRef(false)
const error = shallowRef('')
watch([mode, when, quotaAccountId, quotaUsedPercent], () => {
  error.value = ''
})
const proxyError = computed(() => accountProxyError(form.value))
const submitLabel = computed(() => mode.value === 'quota' ? '保存额度规则' : mode.value === 'scheduled' ? (plan?.state === 'scheduled' ? '保存改期' : '确认定时') : mode.value === 'now' ? '立即执行' : '保存草稿')

async function submit(cancel = false) {
  if (busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    if (cancel) {
      if (!props.row)
        return
      await saveEnrollmentPlan({ id: props.row.id, revision: props.row.revision, mode: 'cancel' })
    }
    else {
      const time = mode.value === 'scheduled' ? new Date(initialWhen === when.value && plan?.when ? plan.when : when.value).getTime() : null
      if (time !== null && (!Number.isFinite(time) || time <= Date.now() || formatDateTime(time).slice(0, 16).replace(' ', 'T') !== when.value))
        throw new Error('请选择晚于现在的执行时间')
      if (mode.value === 'quota' && (!quotaAccountId.value || !Number.isInteger(quotaUsedPercent.value) || quotaUsedPercent.value < 1 || quotaUsedPercent.value > 100))
        throw new Error('请选择监控账号，并设置 1 至 100% 的周额度阈值')
      if (proxyError.value || await fields.value?.validate() === false)
        throw new Error(proxyError.value || '请检查账号设置')
      const config = {
        ...(form.value.importTemplate ? { template: { id: form.value.importTemplate.id, revision: form.value.importTemplate.revision } } : {}),
        newAccount: {
          settings: accountImportSettings(form.value),
          outboundProxyId: accountCreateEgress(form.value, true).outboundProxyId || undefined,
          qualityTemplate: accountImportQualityTemplate(form.value),
        },
      }
      const execution = { mode: mode.value, when: time === null ? null : new Date(time).toISOString(), ...(mode.value === 'quota' ? { quotaRule: { accountId: quotaAccountId.value!, usedPercent: quotaUsedPercent.value } } : {}) }
      if (props.revisions) {
        const results = await saveImportedPlans({ revisions: props.revisions, ...execution, ...config })
        const saved = results.filter(row => row.success).length
        const firstError = results.find(row => !row.success)?.message
        const action = { draft: '已保存草稿', now: '已加入重登队列', scheduled: '已安排定时入池', quota: '已保存额度触发规则' }[mode.value]
        const summary = `${saved} 个账号${action}${firstError ? `，${results.length - saved} 个未安排：${firstError}` : ''}`
        if (firstError)
          toast.warning(summary)
        else
          toast.success(summary)
      }
      else if (props.row) {
        await saveEnrollmentPlan({ id: props.row.id, revision: props.row.revision, ...execution, ...config })
      }
    }
    emit('changed')
    open.value = false
  }
  catch (cause) { error.value = errorMessage(cause) }
  finally { busy.value = false }
}
</script>

<template>
  <BaseModal v-model="open" :title="revisions ? `安排入池 · ${Object.keys(revisions).length} 个账号` : '安排入池'" :description="row?.email" size="lg" :dismissible="!busy" @after-leave="emit('close')">
    <section class="mb-5 grid min-w-0 gap-3 border-b border-cp-border-secondary pb-5">
      <h3 class="m-0 text-cp-sm font-semibold">
        执行方式
      </h3>
      <div class="min-w-0 overflow-x-auto">
        <BaseSegmented v-model="mode" class="[&_svg]:hidden sm:[&_svg]:block" label="执行方式" :options="modes" :disabled="busy" size="sm" />
      </div>
      <EnrollmentQuotaRuleFields v-if="mode === 'quota'" v-model:account-id="quotaAccountId" v-model:used-percent="quotaUsedPercent" :initial-label="quotaAccountId === plan?.quotaRule?.accountId ? plan?.quotaAccountLabel ?? undefined : undefined" :disabled="busy" />
      <EnrollmentTimePicker v-if="mode === 'scheduled'" v-model="when" :disabled="busy" />
    </section>
    <AccountSetupFields ref="fields" v-model="form" hide-provider :groups="groups" :groups-loading="loading" :disabled="busy" :proxy-error="proxyError" />
    <template #footer>
      <div class="flex w-full min-w-0 flex-wrap items-center justify-end gap-2">
        <p v-if="error || (paused && mode === 'now')" class="m-0 w-full text-cp-sm text-cp-error" role="alert">
          {{ error || '队列已暂停' }}
        </p>
        <BaseButton v-if="plan?.state === 'scheduled' || waitingQuota" class="mr-auto" :disabled="busy" @click="submit(true)">
          {{ waitingQuota ? '取消规则' : '取消定时' }}
        </BaseButton>
        <BaseButton :disabled="busy" @click="open = false">
          关闭
        </BaseButton>
        <BaseButton variant="primary" :loading="busy" :disabled="paused && mode === 'now'" @click="submit()">
          {{ submitLabel }}
        </BaseButton>
      </div>
    </template>
  </BaseModal>
</template>
