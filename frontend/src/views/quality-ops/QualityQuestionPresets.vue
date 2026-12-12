<script setup lang="ts">
import { computed } from 'vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { FINAL_ANSWER_JUDGE_PROMPT, QUESTION_PRESETS } from './presets'

const props = defineProps<{ prompt: string, referenceAnswer: string }>()
const emit = defineEmits<{ select: [value: { prompt: string, referenceAnswer: string, judgePrompt: string }] }>()
const selection = computed({
  get: () => QUESTION_PRESETS.find(p => p.prompt === props.prompt && p.referenceAnswer === props.referenceAnswer)?.id ?? '',
  set: (id: string) => {
    const preset = QUESTION_PRESETS.find(p => p.id === id)
    if (preset)
      emit('select', { prompt: preset.prompt, referenceAnswer: preset.referenceAnswer, judgePrompt: FINAL_ANSWER_JUDGE_PROMPT })
  },
})
const options = [{ value: '', label: '保留当前题目' }, ...QUESTION_PRESETS.map(p => ({ value: p.id, label: p.label }))]
</script>

<template>
  <div class="grid gap-2">
    <div id="quality-question-preset-label" class="text-cp-sm font-medium">
      可选题目
    </div>
    <BaseSelect id="quality-question-preset" v-model="selection" :options="options" aria-labelledby="quality-question-preset-label" />
  </div>
</template>
