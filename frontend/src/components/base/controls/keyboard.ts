export function isComposingKey(event: KeyboardEvent) {
  // 部分输入法在确认候选词时已结束 composition，只保留 229 键码
  return event.isComposing || event.keyCode === 229
}
