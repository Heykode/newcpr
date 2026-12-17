import { computed, inject } from 'vue'
import { formKey } from '../context'

// 控件将 disabled 的默认值设为 undefined，保留显式 false 对表单禁用的覆盖。
export function useFormDisabled(props: { readonly disabled?: boolean }) {
  const form = inject(formKey, null)
  return computed(() => props.disabled ?? form?.disabled.value ?? false)
}
