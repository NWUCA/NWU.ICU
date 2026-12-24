<template>
  <template v-for="(part, index) in highlightedParts" :key="index">
    <mark v-if="part.highlighted" class="rounded bg-amber-100 px-0.5 text-inherit">{{ part.text }}</mark>
    <template v-else>{{ part.text }}</template>
  </template>
</template>

<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(defineProps<{
  text: string
  highlightRanges?: [number, number][]
}>(), {
  highlightRanges: () => [],
})

const highlightedParts = computed(() => {
  if (!props.highlightRanges.length) return [{ text: props.text, highlighted: false }]
  // The API counts Unicode code points. JS string offsets count UTF-16 code
  // units, so slicing strings directly splits emoji and shifts later matches.
  const characters = Array.from(props.text)
  const parts: { text: string, highlighted: boolean }[] = []
  let currentIndex = 0

  for (const [start, end] of props.highlightRanges) {
    const safeStart = Math.max(currentIndex, start)
    const safeEnd = Math.min(characters.length, end)
    if (safeStart >= safeEnd) continue

    if (currentIndex < safeStart) {
      parts.push({ text: characters.slice(currentIndex, safeStart).join(''), highlighted: false })
    }
    parts.push({ text: characters.slice(safeStart, safeEnd).join(''), highlighted: true })
    currentIndex = safeEnd
  }

  if (currentIndex < characters.length) {
    parts.push({ text: characters.slice(currentIndex).join(''), highlighted: false })
  }

  return parts
})
</script>
