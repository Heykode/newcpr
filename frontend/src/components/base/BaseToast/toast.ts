import { reactive } from 'vue'

export type ToastType = 'success' | 'error' | 'warning' | 'info'

export interface ToastMessage {
  id: string
  type: ToastType
  title?: string
  message: string
  duration: number
}

export interface ToastOptions {
  title?: string
  duration?: number
}

const DEFAULT_DURATION = 3000
const messages = reactive<ToastMessage[]>([])
const timers = new Map<string, { timer?: number, remaining: number, started: number, reasons: Set<string> }>()
function resume(id: string, reason: string) {
  const state = timers.get(id)
  if (!state)
    return
  state.reasons.delete(reason)
  if (state.reasons.size || state.timer !== undefined)
    return
  state.started = Date.now()
  state.timer = window.setTimeout(remove, state.remaining, id)
}
function pause(id: string, reason: string) {
  const state = timers.get(id)
  if (!state)
    return
  state.reasons.add(reason)
  if (state.timer !== undefined) {
    window.clearTimeout(state.timer)
    state.timer = undefined
    state.remaining = Math.max(0, state.remaining - (Date.now() - state.started))
  }
}

function normalizeOptions(options: number | ToastOptions = DEFAULT_DURATION) {
  if (typeof options === 'number') {
    return {
      duration: options,
      title: undefined,
    }
  }

  return {
    duration: options.duration ?? DEFAULT_DURATION,
    title: options.title,
  }
}

function remove(id: string) {
  const timer = timers.get(id)
  if (timer !== undefined) {
    window.clearTimeout(timer.timer)
    timers.delete(id)
  }

  const index = messages.findIndex(message => message.id === id)
  if (index >= 0) {
    messages.splice(index, 1)
  }
}

function show(type: ToastType, message: string, options?: number | ToastOptions) {
  const { duration, title } = normalizeOptions(options)
  const id = `toast_${Date.now()}_${Math.random().toString(16).slice(2)}`

  messages.push({
    id,
    type,
    message,
    duration,
    title,
  })

  if (duration > 0) {
    timers.set(id, { remaining: duration, started: Date.now(), reasons: new Set() })
    resume(id, 'initial')
  }

  return id
}

export const toast = {
  messages,
  show,
  remove,
  pause,
  resume,
  success: (message: string, options?: number | ToastOptions) => show('success', message, options),
  error: (message: string, options?: number | ToastOptions) => show('error', message, options),
  warning: (message: string, options?: number | ToastOptions) => show('warning', message, options),
  info: (message: string, options?: number | ToastOptions) => show('info', message, options),
}
