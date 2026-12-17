<script setup lang="ts">
import { LoaderCircle } from '@lucide/vue'
import { computed } from 'vue'
import { useFormDisabled } from './BaseForm/composables/useFormDisabled'
import { useComponentSize } from './controls/size'

type IconButtonVariant = 'primary' | 'secondary' | 'success' | 'ghost' | 'link' | 'destructive'
type IconButtonSize = 'sm' | 'md' | 'lg'

const props = withDefaults(
  defineProps<{
    label: string
    variant?: IconButtonVariant
    size?: IconButtonSize
    loading?: boolean
    disabled?: boolean
    pressed?: boolean
    type?: 'button' | 'submit' | 'reset'
  }>(),
  {
    variant: 'ghost',

    loading: false,
    disabled: undefined,
    pressed: undefined,
    type: 'button',
  },
)

defineSlots<{
  loading?: () => unknown
  default: () => unknown
}>()

const variantClasses: Record<IconButtonVariant, string> = {
  primary:
    'bg-(--cp-button-primary-bg) text-(--cp-button-primary-color) shadow-cp-button hover:bg-(--cp-button-primary-hover-bg) active:bg-(--cp-button-primary-active-bg) active:shadow-cp-button-active',
  secondary:
    'bg-(--cp-icon-button-secondary-bg) text-cp-text-secondary shadow-cp-button hover:bg-(--cp-icon-button-secondary-hover-bg) hover:text-cp-text active:bg-(--cp-icon-button-secondary-active-bg) active:shadow-cp-button-active',
  success:
    'bg-cp-success-container text-cp-success-on-container shadow-none hover:bg-cp-success-container-hover active:bg-cp-success-container-active',
  ghost:
    'bg-transparent text-cp-text-secondary shadow-none hover:bg-(--cp-icon-button-secondary-hover-bg) hover:text-cp-text active:bg-(--cp-icon-button-secondary-active-bg)',
  link:
    'bg-transparent text-cp-text-secondary shadow-none hover:bg-transparent hover:text-cp-text active:bg-transparent active:text-cp-text',
  destructive: 'bg-transparent text-cp-error-text shadow-none hover:bg-cp-error-container-hover hover:text-cp-error-on-container active:bg-cp-error-container-active active:text-cp-error-on-container',
}

const disabled = useFormDisabled(props)
const componentSize = useComponentSize(() => props.size, 'md')

const sizeClasses: Record<IconButtonSize, string> = {
  sm: 'size-cp-control-sm [&>svg]:size-3.5',
  md: 'size-cp-control [&>svg]:size-4',
  lg: 'size-cp-control-lg [&>svg]:size-4.5',
}

const spinnerSizes: Record<IconButtonSize, number> = {
  sm: 14,
  md: 16,
  lg: 18,
}

const classes = computed(() => [
  'inline-grid shrink-0 touch-manipulation place-items-center rounded-cp border-0 leading-none outline-none transition-[background-color,box-shadow,color,opacity,transform] duration-150 motion-safe:active:scale-[0.96] motion-reduce:transition-none',
  'focus-visible:ring-2 focus-visible:ring-cp-control-outline focus-visible:ring-offset-2 focus-visible:ring-offset-cp-bg-container',
  'disabled:cursor-not-allowed disabled:transform-none disabled:text-cp-text-disabled disabled:shadow-none',
  props.variant === 'link' ? 'disabled:bg-transparent' : 'disabled:bg-cp-bg-container-disabled',
  sizeClasses[componentSize.value],
  variantClasses[props.variant],
  props.pressed ? 'bg-cp-bg-text-active text-cp-text' : undefined,
])
</script>

<template>
  <button
    :type="type"
    :class="classes"
    :disabled="disabled || loading"
    :aria-label="label"
    :aria-pressed="pressed"
    :aria-busy="loading || undefined"
  >
    <span
      v-if="loading"
      class="inline-grid place-items-center [&>svg]:block [&>svg]:origin-center [&>svg]:transform-view [&>svg]:will-change-transform"
    >
      <slot name="loading">
        <LoaderCircle class="animate-spin motion-reduce:animate-none" :size="spinnerSizes[componentSize]" />
      </slot>
    </span>
    <span v-else class="inline-grid place-items-center">
      <slot />
    </span>
  </button>
</template>
