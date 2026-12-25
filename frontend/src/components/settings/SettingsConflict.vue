<template>
  <div role="alert" class="mt-3 space-y-2 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-950">
    <p class="whitespace-pre-wrap break-words">其他页面已将{{ label }}改为「{{ current || '空白' }}」。请选择要保留的内容。</p>
    <div class="flex flex-wrap gap-3">
      <button type="button" class="py-1 underline" @click="emit('resolve', false)">使用已保存的值</button>
      <button type="button" class="py-1 underline" @click="emit('resolve', true)">保留我的修改</button>
    </div>
  </div>
</template>

<script setup lang="ts">
defineProps<{ label: string; current: string }>()
const emit = defineEmits<{ resolve: [keepDraft: boolean] }>()
</script>
