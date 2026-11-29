import type { Component } from 'vue'
import type { ComponentSize } from '../controls/types'

export interface IconPickerOption {
  value: string
  label: string
  icon: Component
  disabled?: boolean
}

export interface IconPickerProps {
  options: readonly IconPickerOption[]
  size?: ComponentSize
  disabled?: boolean
  clearable?: boolean
  validateEvent?: boolean
  placeholder?: string
  clearLabel?: string
}

export interface IconPickerEmits {
  change: [value: string | undefined]
  clear: []
  visibleChange: [open: boolean]
  focus: [event: FocusEvent]
  blur: [event: FocusEvent]
}

export interface IconPickerInstance {
  focus: () => void
  blur: () => void
  open: () => void
  close: () => void
  clear: () => void
}
