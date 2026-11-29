import type { UsageDisplayRecord } from '../../src/views/usage/utils/records'
import { createApp, h, ref } from 'vue'
import BaseButton from '../../src/components/base/BaseButton.vue'
import BaseModal from '../../src/components/base/BaseModal/index.vue'
import BaseSegmented from '../../src/components/base/BaseSegmented.vue'
import BaseSelect from '../../src/components/base/BaseSelect.vue'
import BaseTextarea from '../../src/components/base/BaseTextarea.vue'
import { i18n, setLocale } from '../../src/i18n'
import { applyResolvedTheme, DEFAULT_CUSTOM_THEME_COLOR, resolveTheme } from '../../src/theme'
import KeyReferenceAccountPicker from '../../src/views/api-keys/components/KeyReferenceAccountPicker.vue'
import UsageErrorCell from '../../src/views/usage/components/UsageErrorCell.vue'
import '../../src/styles/index.css'

async function mount() {
  await setLocale('zh-Hans')
  const theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light'
  applyResolvedTheme(document.documentElement, resolveTheme(theme, 'qianxing', DEFAULT_CUSTOM_THEME_COLOR, {}))
  createApp({
    setup() {
      const first = ref(true)
      const second = ref(false)
      const text = ref('')
      const choice = ref('a')
      const selected = ref('one')
      const reference = ref<string>()
      return () => h('main', { style: 'padding:12px;min-height:200vh' }, [
        h(BaseTextarea, { 'modelValue': text.value, 'onUpdate:modelValue': value => text.value = value, 'autosize': { minRows: 2 }, 'aria-label': 'Autosize' }),
        h(BaseSegmented, { 'modelValue': choice.value, 'onUpdate:modelValue': value => choice.value = value, 'options': [{ label: 'Alpha', value: 'a' }, { label: 'Beta', value: 'b' }], 'label': 'Choice' }),
        h(BaseSelect, { 'modelValue': selected.value, 'onUpdate:modelValue': value => selected.value = value as string, 'filterable': true, 'options': [{ value: 'one', label: 'One', description: 'Hidden description' }], 'aria-label': 'Search choice' }),
        h('section', { 'aria-label': 'Reference fixture' }, [h(KeyReferenceAccountPicker, { 'keyId': 'key_fixture', 'active': true, 'disabled': false, 'modelValue': reference.value, 'onUpdate:modelValue': value => reference.value = value })]),
        h('section', { 'aria-label': 'Usage fixture' }, [h(UsageErrorCell, { record: { outcome: 'failed', errorCode: 'upstream_capacity_unavailable', errorKind: 'rate_limited', errorOrigin: 'upstream', errorMessage: 'Raw upstream fixture', provider: 'openai' } as UsageDisplayRecord })]),
        first.value ? h(BaseModal, { modelValue: true, title: 'First' }, { default: () => h(BaseButton, { onClick: () => { second.value = true } }, () => 'Open second') }) : null,
        h(BaseModal, { 'modelValue': second.value, 'onUpdate:modelValue': value => second.value = value, 'title': 'Second' }, { default: () => h(BaseButton, { onClick: () => { first.value = false } }, () => 'Remove first') }),
      ])
    },
  }).use(i18n).mount('#app')
}
void mount()
