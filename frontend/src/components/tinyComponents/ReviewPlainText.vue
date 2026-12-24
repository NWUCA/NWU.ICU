<template>
  <div :class="lineClampClass">
    <SearchHighlight :text="processedContent" :highlight-ranges="highlightRanges" />
  </div>
</template>

<script lang="ts" setup>
import { computed } from 'vue'
import SearchHighlight from './SearchHighlight.vue'

const props = withDefaults(defineProps<{
    content: string
    lines?: 1 | 2 | 3
    highlightRanges?: [number, number][]
}>(), {
    lines: 3,
    highlightRanges: () => [],
})

const lineClampClass = computed(() => ({
    'line-clamp-1': props.lines === 1,
    'line-clamp-2': props.lines === 2,
    'line-clamp-3': props.lines === 3,
}))

const processedContent = computed(() => {
    const newContent = props.content.replace(/<img\b[^>]*>/gi, '[图片]\n')
    const doc = new DOMParser().parseFromString(newContent, 'text/html')
    return doc.body.textContent ?? ''
})
</script>
