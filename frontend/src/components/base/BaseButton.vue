<script setup lang="ts">
import { LoaderCircle } from '@lucide/vue'
import { computed } from 'vue'
import { useFormDisabled } from './BaseForm/composables/useFormDisabled'
import { useComponentSize } from './controls/size'

type ButtonVariant = 'primary' | 'secondary' | 'soft' | 'ghost' | 'link' | 'destructive'
type ButtonSize = 'sm' | 'md' | 'lg'

const props = withDefaults(
  defineProps<{
    variant?: ButtonVariant
    size?: ButtonSize
    loading?: boolean
    disabled?: boolean
    type?: 'button' | 'submit' | 'reset'
  }>(),
  {
    variant: 'secondary',

    loading: false,
    disabled: undefined,
    type: 'button',
  },
)

defineSlots<{
  icon?: () => unknown
  loading?: () => unknown
  default: () => unknown
}>()

const variantClasses: Record<ButtonVariant, string> = {
  primary:
    'bg-(--cp-button-primary-bg) text-(--cp-button-primary-color) shadow-cp-button hover:bg-(--cp-button-primary-hover-bg) active:bg-(--cp-button-primary-active-bg) active:shadow-cp-button-active',
  secondary:
    'bg-(--cp-button-secondary-bg) text-cp-text shadow-cp-button hover:bg-(--cp-button-secondary-hover-bg) active:bg-(--cp-button-secondary-active-bg) active:shadow-cp-button-active',
  soft:
    'bg-cp-primary-container text-cp-primary-on-container shadow-none hover:bg-cp-primary-container-hover active:bg-cp-primary-container-hover',
  ghost:
    'bg-transparent text-cp-text-secondary shadow-none hover:bg-(--cp-button-secondary-hover-bg) hover:text-cp-text active:bg-(--cp-button-secondary-active-bg)',
  link:
    'bg-transparent text-cp-text-secondary shadow-none hover:bg-transparent hover:text-cp-text active:bg-transparent active:text-cp-text',
  destructive: 'bg-cp-error-container text-cp-error-on-container shadow-none hover:bg-cp-error-container-hover active:bg-cp-error-container-active',
}

const disabled = useFormDisabled(props)
const componentSize = useComponentSize(() => props.size, 'md')

const sizeClasses: Record<ButtonSize, string> = {
  sm: 'h-cp-control-sm gap-1.5 px-3 text-xs',
  md: 'h-cp-control gap-2 px-4 text-cp',
  lg: 'h-cp-control-lg gap-2.5 px-5 text-cp-lg',
}

const spinnerSizes: Record<ButtonSize, number> = {
  sm: 14,
  md: 15,
  lg: 17,
}

const classes = computed(() => [
  'cp-button inline-flex shrink-0 touch-manipulation items-center justify-center rounded-cp border-0 font-medium leading-none outline-none transition-[background-color,box-shadow,color,opacity,transform] duration-150 motion-safe:active:translate-y-px motion-safe:active:scale-[0.985] motion-reduce:transition-none',
  'focus-visible:ring-2 focus-visible:ring-cp-control-outline focus-visible:ring-offset-2 focus-visible:ring-offset-cp-bg-container',
  'disabled:cursor-not-allowed disabled:transform-none disabled:text-cp-text-disabled disabled:shadow-none',
  props.variant === 'link' ? 'disabled:bg-transparent' : 'disabled:bg-cp-bg-container-disabled',
  sizeClasses[componentSize.value],
  variantClasses[props.variant],
])
</script>

<template>
  <button :type="type" :class="classes" :data-variant="variant" :disabled="disabled || loading" :aria-busy="loading || undefined">
    <span v-if="loading" class="inline-grid shrink-0 place-items-center leading-none">
      <slot name="loading">
        <LoaderCircle class="animate-spin motion-reduce:animate-none" :size="spinnerSizes[componentSize]" />
      </slot>
    </span>
    <span v-else-if="$slots.icon" class="inline-grid shrink-0 place-items-center">
      <slot name="icon" />
    </span>
    <span class="inline-flex min-w-0 items-center justify-center gap-2">
      <slot />
    </span>
  </button>
</template>
