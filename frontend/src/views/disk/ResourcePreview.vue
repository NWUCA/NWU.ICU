<template>
  <main aria-label="资料预览" class="flex h-[calc(100dvh-4rem-1px)] min-h-64 flex-col bg-white">
    <header class="flex items-center gap-3 border-b border-zinc-200 px-4 py-2 sm:px-6">
      <a :href="resourcePageUrl(file.path)" aria-label="返回文件详情" class="inline-flex h-9 w-9 items-center justify-center rounded-md hover:bg-zinc-100">
        <ArrowLeft class="h-4 w-4" aria-hidden="true" />
      </a>
      <h1 class="min-w-0 flex-1 truncate text-sm font-medium text-zinc-950" :title="file.name">{{ file.name }}</h1>
      <a v-if="url" :href="url" :download="file.name" class="inline-flex h-9 items-center gap-2 rounded-md bg-zinc-950 px-3 text-sm font-medium text-white hover:bg-zinc-800">
        <Download class="h-4 w-4" aria-hidden="true" />保存文件
      </a>
    </header>
    <div v-if="error" class="px-5 py-12 text-center text-sm">
      <p role="alert">{{ error }}</p>
      <div class="mt-5 flex justify-center gap-3">
        <button type="button" class="rounded-md bg-zinc-950 px-4 py-2 text-white" @click="retry">重新加载</button>
        <button v-if="canFallback" type="button" class="rounded-md border border-zinc-200 px-4 py-2" @click="nativePreview">通过服务器预览</button>
      </div>
    </div>
    <div v-else-if="!url" class="m-auto w-full max-w-md px-6 py-14 text-sm">
      <div class="flex flex-wrap justify-between gap-2">
        <span role="status">{{ relayed ? '正在通过服务器加载…' : '正在加载预览…' }}</span>
        <span class="text-zinc-500">{{ formatResourceSize(received) }} / {{ formatResourceSize(file.size) }}</span>
      </div>
      <progress class="mt-3 h-1.5 w-full accent-zinc-900" aria-label="预览加载进度" :value="received" :max="file.size || 1" />
    </div>
    <img v-else-if="mime?.startsWith('image/')" :src="url" :alt="file.name" class="min-h-0 flex-1 object-contain" />
    <div v-else-if="needsViewer" class="m-auto px-6 text-center text-sm">
      浏览器无法嵌入 PDF。<a :href="url" target="_blank" rel="noopener noreferrer" class="underline">在新窗口打开</a>或保存文件后查看。
    </div>
    <iframe v-else :src="url" :title="file.name" class="min-h-0 w-full flex-1 border-0" />
  </main>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { ArrowLeft, Download } from 'lucide-vue-next'
import { api } from '@/lib/requests'
import { formatResourceSize, resourcePageUrl, type ResourceEntry } from '@/lib/resourceBrowser'
import { removeTemporary, startResourceTransfer } from '@/lib/resourceTransferClient'
import { previewMime } from './previewMime'

const { file } = defineProps<{ file: ResourceEntry }>()
const mime = previewMime(file.name)
const needsViewer = mime === 'application/pdf' && navigator.pdfViewerEnabled === false
const url = ref('')
const received = ref(0)
const relayed = ref(false)
const error = ref('')
const canFallback = ref(false)
const fallback = new AbortController()
const controller = new AbortController()
const { signal } = controller
let temporary: string | undefined

// Unsupported workers or insufficient temporary storage use the original
// inline endpoint. Authorization failures never fall back to an unsigned URL.
async function nativePreview() {
  const { signal } = fallback
  canFallback.value = false
  error.value = ''
  received.value = 0
  relayed.value = true
  try {
    const response = await api.post({
      url: '/api/resources/file/authorize/',
      query: { path: file.path, revision: file.revision, inline: true }, options: { signal },
    })
    if (signal.aborted) return
    if (response.status === 200) window.location.replace(response.content.url)
    else error.value = response.errors?.[0]?.err_msg || '无法打开预览。'
  } catch {
    if (!signal.aborted) error.value = '无法连接网站，请稍后重试。'
  }
}

function dispose() {
  controller.abort()
  fallback.abort()
  if (url.value) URL.revokeObjectURL(url.value)
  url.value = ''
  void removeTemporary(temporary)
  temporary = undefined
}

function retry() { window.location.reload() }

onMounted(() => {
  const { name, path, revision, modified_at, size } = file
  if (!mime || size === null) {
    error.value = '此文件无法预览。'
    return
  }
  const job = { zip: false, files: [{ name, path, revision, modified_at, size }] }
  startResourceTransfer(job, signal, data => {
    if (data.type === 'progress') received.value = data.data.received
    else if (data.type === 'relayed') relayed.value = true
    else if (data.type === 'native') void nativePreview()
    else if (data.type === 'failed') {
      controller.abort()
      error.value = data.error
      canFallback.value = !data.changed
    }
    else if (data.type === 'ready') {
      controller.abort()
      temporary = data.temporary
      url.value = URL.createObjectURL(data.blob.slice(0, data.blob.size, mime))
    }
  }, true)
  window.addEventListener('pagehide', hide)
})
function hide(event: PageTransitionEvent) {
  if (!event.persisted) dispose()
}
onBeforeUnmount(() => {
  window.removeEventListener('pagehide', hide)
  dispose()
})
</script>
