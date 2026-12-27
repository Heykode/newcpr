<script setup lang="ts">
import type { BuiltinProvider } from '@/providers/catalog'
import { Save } from '@lucide/vue'
import { computed, nextTick, provide, ref, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import { descriptionOverflowKey } from '@/components/base/BaseForm/context'
import BaseForm from '@/components/base/BaseForm/index.vue'
import BasePageHeader from '@/components/base/BasePageHeader.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import ProviderSelect from '@/components/ProviderSelect.vue'
import { t } from '@/i18n'

import AccountWarmupCard from './components/AccountWarmupCard.vue'
import AdminApiKeyCard from './components/AdminApiKeyCard.vue'
import AdminPasswordCard from './components/AdminPasswordCard.vue'
import AntigravityQueryCard from './components/AntigravityQueryCard.vue'
import SettingsBackupSection from './components/backup/SettingsBackupSection.vue'

import SettingsCleanupSection from './components/cleanup/SettingsCleanupSection.vue'
import ClientVersionSettings from './components/client-version/index.vue'
import CodexQuotaOverdraftCard from './components/CodexQuotaOverdraftCard.vue'
import AccountErrorProtectionCard from './components/error-protection/AccountErrorProtectionCard.vue'
import ModelAliasesCard from './components/ModelAliasesCard.vue'
import NotificationChannelsCard from './components/NotificationChannelsCard.vue'
import OpenAiRequestSettingsCard from './components/OpenAiRequestSettingsCard.vue'
import OutboundUserAgentCard from './components/OutboundUserAgentCard.vue'
import PricingSettings from './components/pricing/index.vue'
import PrivacySettings from './components/privacy/index.vue'
import PromptRewriteSettings from './components/prompt-rewrite/index.vue'
import RequestProfileCard from './components/RequestProfileCard.vue'
import RotationStrategyCard from './components/RotationStrategyCard.vue'
import RuntimeSettingsCard from './components/RuntimeSettingsCard.vue'
import { useAdminApiKey } from './composables/useAdminApiKey'
import { useSettingsForm } from './composables/useSettingsForm'
import { useSettingsFormRules } from './composables/useSettingsFormRules'
import { useSettingsLeaveGuard } from './composables/useSettingsLeaveGuard'
import { rotationOptions } from './constants'

const route = useRoute()
const router = useRouter()
const configurationScope = ref('common')
const provider = ref<BuiltinProvider>('openai')

type SettingsSection = 'runtime' | 'backup' | 'cleanup'

const section = computed<SettingsSection>(() =>
  route.name === 'settings-cleanup' ? 'cleanup' : route.name === 'settings-backup' ? 'backup' : 'runtime',
)

function switchSection(value: string): void {
  const paths: Record<SettingsSection, string> = {
    runtime: '/settings',
    backup: '/settings/backup',
    cleanup: '/settings/cleanup',
  }
  const nextSection: SettingsSection = value === 'cleanup' ? 'cleanup' : value === 'backup' ? 'backup' : 'runtime'
  void router.push(paths[nextSection])
}

const {
  loading,
  saving,
  error,
  form,
  mappings,
  addMapping,
  updateMapping,
  removeMapping,
  refreshMarginSecondsValue,
  refreshConcurrencyValue,
  maxConcurrentPerAccountValue,
  maxRpmPerAccountValue,
  openaiGuardianReservedConcurrencyValue,
  unitFields,
  sessionAffinityTtlHoursValue,
  minCodexDesktopVersionError,
  minCodexCliVersionError,
  hasChanges,
  saveSettings,
  markOpenAiProfileSaved,
  loadSettings,
} = useSettingsForm()

const profileCard = useTemplateRef<InstanceType<typeof OutboundUserAgentCard>>('profileCard')
const protectionCard = useTemplateRef<InstanceType<typeof AccountErrorProtectionCard>>('protectionCard')
const settingsForm = useTemplateRef<InstanceType<typeof BaseForm>>('settingsForm')
const validationModel = computed(() => ({ ...form, modelMappings: mappings.value }))
const settingsRules = useSettingsFormRules(form)
async function requestSave() {
  if (await settingsForm.value?.validate().catch(() => false)) {
    if (!profileCard.value?.saving)
      await saveSettings()
    return
  }
  configurationScope.value = 'common'
  await nextTick()
  const first = settingsForm.value?.fields.find(field => field.validateState === 'error')
  if (first) {
    protectionCard.value?.showField(first.propString)
    await nextTick()
  }
  first?.scrollIntoView({ block: 'center' })
  first?.focus()
}

const backupSection = ref<InstanceType<typeof SettingsBackupSection> | null>(null)
const hasUnsavedChanges = computed(() => (section.value === 'runtime' && hasChanges.value) || !!backupSection.value?.hasChanges)
const { showLeaveConfirm, confirmLeave, finishLeave } = useSettingsLeaveGuard(hasUnsavedChanges)

const {
  loading: adminKeyLoading,
  regenerating: adminKeyRegenerating,
  deleting: adminKeyDeleting,
  showDeleteModal: showDeleteAdminKeyModal,
  generatedKey: generatedAdminApiKey,
  status: adminApiKeyStatus,
  regenerate: handleRegenerateAdminApiKey,
  remove: handleDeleteAdminApiKey,
  loadStatus: loadAdminApiKeyStatus,
} = useAdminApiKey()

// 只在切到对应分区时才加载各自接口，避免打开备份页也请求运行设置数据。
watch(
  section,
  (value) => {
    if (value === 'runtime') {
      void loadSettings()
      void loadAdminApiKeyStatus()
    }
  },
  { immediate: true },
)
provide(descriptionOverflowKey, true)
</script>

<template>
  <div class="w-full">
    <BaseConfirmModal
      v-model="showLeaveConfirm"
      :title="t('settings.page.unsavedChanges.title')"
      :description="t('settings.page.unsavedChanges.description')"
      :confirm-text="t('settings.page.unsavedChanges.leave')"
      :cancel-text="t('settings.page.unsavedChanges.stay')"
      @confirm="confirmLeave"
      @after-leave="finishLeave"
    />
    <BasePageHeader :title="t('navigation.settings')" description="管理运行参数、管理员凭据与备份配置" />

    <div class="mt-4 flex min-h-cp-control flex-wrap items-center justify-between gap-3">
      <BaseSegmented
        :model-value="section"
        :label="t('settings.page.sectionsLabel')"
        class="bg-(--cp-input-bg)!"
        :options="[
          { label: '运行设置', value: 'runtime' },
          { label: '备份', value: 'backup' },
          { label: '日志清理', value: 'cleanup' },
        ]"
        @update:model-value="switchSection"
      />
      <BaseButton
        v-if="section === 'runtime'"
        variant="primary"
        :loading="saving"
        :disabled="loading || profileCard?.saving"
        @click="requestSave"
      >
        <template #icon>
          <Save class="size-4" />
        </template>
        {{ saving ? '保存中...' : '保存全部设置' }}
      </BaseButton>
    </div>

    <BaseForm v-if="section === 'runtime'" ref="settingsForm" as="div" :model="validationModel" :rules="settingsRules" :validate-on-rule-change="false" scroll-to-error focus-on-error class="mt-5 grid w-full gap-5">
      <BaseSegmented
        v-model="configurationScope"
        label="配置范围"
        :options="[
          { label: '通用与 Codex 配置', value: 'common' },
          { label: '工作区隐私', value: 'privacy' },
          { label: '模型价目', value: 'pricing' },
        ]"
      />
      <div v-show="configurationScope === 'common'" class="grid min-w-0 gap-5" role="region" aria-label="通用与 Codex 配置">
        <PromptRewriteSettings v-model="form.promptRewriteRules" :disabled="loading || saving" :ready="!loading" />
        <AdminPasswordCard />
        <AdminApiKeyCard
          v-model:generated-key="generatedAdminApiKey"
          :status="adminApiKeyStatus"
          :loading="adminKeyLoading"
          :regenerating="adminKeyRegenerating"
          :deleting="adminKeyDeleting"
          @regenerate="handleRegenerateAdminApiKey"
          @request-delete="showDeleteAdminKeyModal = true"
        />

        <NotificationChannelsCard />

        <RuntimeSettingsCard
          v-model:account-affinity="form.accountAffinity"
          v-model:migrate-session-on-account-loss="form.migrateSessionOnAccountLoss"
          v-model:session-affinity-ttl-hours="sessionAffinityTtlHoursValue"
          v-model:max-concurrent-per-account="maxConcurrentPerAccountValue"
          v-model:max-rpm-per-account="maxRpmPerAccountValue"
          v-model:openai-guardian-reserved-concurrency="openaiGuardianReservedConcurrencyValue"
          v-model:refresh-margin-seconds="refreshMarginSecondsValue"
          v-model:refresh-concurrency="refreshConcurrencyValue"
          v-model:overload-wait-action="form.overloadWaitAction"
          v-model:overload-retry-delays-seconds="form.overloadRetryDelaysSeconds"
          v-model:request-tuning="form.requestTuning"
          :units="unitFields"
          :disabled="loading || saving"
        />

        <AccountErrorProtectionCard ref="protectionCard" v-model:session="form.sessionErrorProtection" v-model="form.accountErrorProtection" :disabled="loading || saving" />

        <AccountWarmupCard
          v-model:enabled="form.accountWarmupEnabled"
          v-model:cron="form.accountWarmupCron"
          v-model:model="form.accountWarmupModel"
          :disabled="loading || saving"
        />

        <CodexQuotaOverdraftCard
          v-model:enabled="form.codexQuotaOverdraftEnabled"
          v-model:probe-model="form.codexQuotaOverdraftProbeModel"
          :disabled="loading || saving"
        />

        <ClientVersionSettings
          v-model:require-codex-client="form.requireCodexClient"
          v-model:min-codex-desktop-version="form.minCodexDesktopVersion"
          v-model:min-codex-cli-version="form.minCodexCliVersion"
          :loading="loading"
          :desktop-error="minCodexDesktopVersionError"
          :cli-error="minCodexCliVersionError"
        />

        <section class="grid min-w-0 gap-4" aria-label="平台客户端身份">
          <ProviderSelect v-model="provider" class="justify-self-end" :disabled="loading || saving || profileCard?.saving" />
          <AntigravityQueryCard v-if="provider === 'antigravity'" v-model="form.antigravityBackgroundRefresh" :disabled="loading || saving" />
          <OutboundUserAgentCard v-if="provider === 'openai'" ref="profileCard" :disabled="loading || saving" @saved="markOpenAiProfileSaved" />
          <RequestProfileCard v-else v-model="form.providerRequestProfiles" :provider="provider" :active="section === 'runtime' && configurationScope === 'common' && !loading" :disabled="loading || saving" />
        </section>

        <OpenAiRequestSettingsCard v-model="form.openaiRequestSettings" v-model:pool="form.openaiWebsocketPool" :disabled="loading || saving" />

        <ModelAliasesCard
          :mappings="mappings"
          :loading="loading"
          :error="error"
          @add-mapping="addMapping"
          @update-mapping="updateMapping"
          @remove-mapping="removeMapping"
        />

        <RotationStrategyCard v-model="form.rotationStrategy" v-model:smart-scheduling="form.requestTuning.smartScheduling" v-model:quota-reset-window-weights="form.quotaResetWindowWeights" :quota-reset-defaults="form.quotaResetWindowWeightsDefaults" :options="rotationOptions" :disabled="loading || saving" />

        <BaseConfirmModal
          v-model="showDeleteAdminKeyModal"
          :title="t('settings.access.deleteAdminApiKey')"
          :description="t('settings.access.deleteKeyDescription')"
          destructive
          :confirm-text="t('common.actions.delete')"
          :loading="adminKeyDeleting"
          @confirm="handleDeleteAdminApiKey"
        >
          <p class="m-0">
            {{ t('settings.access.areYouSureYouWantToDelete') }}
          </p>
        </BaseConfirmModal>
      </div>
      <PrivacySettings v-show="configurationScope === 'privacy'" v-model="form.codexPrivacyPolicy" :disabled="loading || saving" />
      <PricingSettings v-if="configurationScope === 'pricing'" />
    </BaseForm>

    <div v-else-if="section === 'cleanup'" class="mt-5">
      <SettingsCleanupSection />
    </div>
    <div v-else class="mt-5">
      <SettingsBackupSection ref="backupSection" :active="section === 'backup'" />
    </div>
  </div>
</template>
