<template>
  <ul :class="compact ? 'mt-3 max-h-52 space-y-2 pr-1' : 'max-h-80 divide-y divide-zinc-100 rounded-lg border border-zinc-200'"
    class="overflow-y-auto overscroll-contain" :aria-label="compact ? '待追加的文件' : '已选择的文件'">
    <li v-for="item in files" :key="item.id" class="flex items-center gap-3 px-3"
      :class="compact ? 'rounded-md border border-zinc-100 bg-zinc-50/50 py-2.5' : 'py-3'">
      <span :class="compact ? 'text-zinc-800' : 'flex h-9 w-9 items-center justify-center rounded-md bg-zinc-100 text-zinc-500'" class="shrink-0">
        <component :is="getFileIcon(item.file.name)" class="h-4 w-4" aria-hidden="true" />
      </span>
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-medium" :title="item.relativePath">{{ item.relativePath }}</p>
        <p class="mt-0.5 text-xs tabular-nums text-zinc-500">{{ formatBytes(item.file.size) }}</p>
      </div>
      <button type="button" class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-zinc-400 hover:bg-zinc-100 hover:text-red-600 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50"
        :disabled="disabled" :aria-label="'移除 ' + item.relativePath" @click="emit('remove', item.id)">
        <X class="h-4 w-4" aria-hidden="true" />
      </button>
    </li>
  </ul>
</template>

<script setup lang="ts">
import { X } from 'lucide-vue-next'
import { formatBytes, type SelectedFile } from './useUploadFiles'
import { getFileIcon } from './uploadControls'

defineProps<{ files: SelectedFile[]; compact?: boolean; disabled: boolean }>()
const emit = defineEmits<{ remove: [id: string] }>()
</script>
