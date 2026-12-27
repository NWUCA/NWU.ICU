<template>
  <div v-if="error" role="alert" class="mt-4 flex items-start gap-3 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"><CircleAlert class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="break-words leading-6">{{ error }}</p><button v-if="failed" type="button" :disabled="loading" class="shrink-0 rounded px-2 py-1 underline disabled:opacity-50" @click="$emit('retry')">重试</button></div>
</template>

<script setup lang="ts">
import { CircleAlert } from 'lucide-vue-next'
import type { useSectionLoader } from './useSectionLoader'

const props = defineProps<{ state: ReturnType<typeof useSectionLoader> }>()
const { error, failed, loading } = props.state
defineEmits<{ retry: [] }>()
</script>
