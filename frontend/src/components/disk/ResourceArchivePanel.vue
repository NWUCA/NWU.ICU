<template>
  <div v-if="control.state.error && !control.state.panel" role="alert" class="my-4 flex items-start gap-2 rounded-lg border border-red-200 bg-red-50 p-3 text-sm leading-6 text-red-700">
    <CircleAlert class="mt-1 h-4 w-4 shrink-0" aria-hidden="true" />
    <p>{{ control.state.error }}</p>
  </div>
  <div v-if="control.state.selecting && !hideSelection" class="fixed inset-x-0 bottom-0 z-30 border-t border-zinc-200 bg-white/95 px-4 pt-3 shadow-[0_-4px_16px_rgba(0,0,0,0.04)] backdrop-blur-sm" style="padding-bottom: max(12px, env(safe-area-inset-bottom))">
    <div class="mx-auto flex max-w-7xl flex-wrap items-center justify-between gap-3 text-sm text-zinc-950">
      <button type="button" :disabled="!state.selected.length" :aria-expanded="showSelected" :aria-controls="selectionId" class="flex items-center gap-2 rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="showSelected = !showSelected">
        <span class="inline-flex h-9 w-9 items-center justify-center rounded-md bg-zinc-100 text-zinc-600"><Files class="h-4 w-4" aria-hidden="true" /></span>
        <span>
          <span class="font-medium">已选 {{ state.selected.length }} 个</span><span class="ml-2 text-zinc-500">· {{ formatResourceSize(control.selectedBytes) }}</span>
          <span v-if="state.selected.length && selectionPending" class="block text-xs text-zinc-500">等待核对搜索结果</span>
          <span v-else-if="control.offPageCount" class="block text-xs text-zinc-500">含其他页 {{ control.offPageCount }} 个</span>
        </span>
        <ChevronUp v-if="state.selected.length" class="h-4 w-4" :class="{ 'rotate-180': showSelected }" aria-hidden="true" />
      </button>
      <button type="button" :disabled="selectionPending || !state.selected.length || state.busy" class="inline-flex h-10 items-center justify-center gap-2 rounded-md bg-zinc-950 px-4 text-sm font-medium text-white transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:pointer-events-none disabled:opacity-50" @click="control.submit()">
        <LoaderCircle v-if="control.state.busy" class="h-4 w-4 animate-spin" aria-hidden="true" />
        <Archive v-else class="h-4 w-4" aria-hidden="true" />
        {{ state.busy ? '正在处理…' : !selectionPending && control.offPageCount ? `打包全部 ${state.selected.length} 个` : '打包下载' }}
      </button>
      <ul v-show="showSelected" :id="selectionId" aria-label="已选文件" class="order-first max-h-[35dvh] w-full divide-y divide-zinc-100 overflow-y-auto overscroll-contain border-b border-zinc-200">
        <li v-for="item in state.selected" :key="item.path" class="flex items-center justify-between gap-3 py-1">
          <span class="break-all">{{ item.path }}</span>
          <button type="button" :disabled="state.busy" :aria-label="`移除 ${item.path}`" class="h-9 shrink-0 rounded-md px-2 text-zinc-600 hover:bg-zinc-100" @click="control.toggle(item)">移除</button>
        </li>
      </ul>
    </div>
  </div>
  <Teleport to="body">
    <div v-if="control.state.panel" class="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" @keydown.esc.stop.prevent="!state.busy && requestClose()">
      <section ref="panel" role="dialog" aria-modal="true" :aria-labelledby="titleId" :aria-describedby="descriptionId" tabindex="-1" class="flex max-h-[calc(100dvh-2rem)] w-full max-w-lg flex-col rounded-xl border border-zinc-200 bg-white text-zinc-950 shadow-[0_20px_60px_-12px_rgba(0,0,0,0.25)] outline-none" @keydown.tab="trapFocus">
        <header class="flex shrink-0 items-start justify-between gap-4 px-5 pt-5 sm:px-6 sm:pt-6">
          <div>
            <h2 :id="titleId" class="text-lg font-semibold tracking-tight">{{ state.zip ? '打包下载' : '下载文件' }}</h2>
            <p :id="descriptionId" class="mt-1.5 text-sm leading-6 text-zinc-500">{{ state.busy ? busyDescription : state.filename }}</p>
            <p v-if="state.showIpNotice" role="note" class="mt-1 text-xs leading-4 text-zinc-500">下载时记录 IP 和网速，用于运营商线路分析。</p>
          </div>
          <button type="button" :aria-label="state.zip ? '关闭打包窗口' : '关闭下载窗口'" class="-mr-1 -mt-1 inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="requestClose"><X class="h-4 w-4" aria-hidden="true" /></button>
        </header>
        <div class="min-h-0 flex-1 space-y-4 overflow-y-auto overscroll-contain px-5 py-5 sm:px-6">
          <div v-if="control.state.error" role="alert" class="flex items-start gap-2 rounded-lg border border-red-200 bg-red-50 p-3 text-sm leading-6 text-red-700">
            <CircleAlert class="mt-1 h-4 w-4 shrink-0" aria-hidden="true" /><p>{{ control.state.error }}</p>
          </div>
          <div v-if="state.busy && file" class="space-y-2 text-sm">
            <p class="break-all font-medium">{{ file.name }}</p>
            <div class="flex flex-wrap justify-between gap-1 text-xs text-zinc-600">
              <span>{{ state.zip ? '第 ' + (state.progress.index + 1) + ' / ' + state.files.length + ' 个文件' : '下载进度' }}</span>
              <span class="tabular-nums">{{ formatResourceSize(state.progress.received) }} / {{ formatResourceSize(file.size) }}</span>
            </div>
            <progress class="archive-progress block h-2 w-full overflow-hidden rounded-full" :value="state.progress.received" :max="Math.max(file.size, 1)" aria-label="当前文件下载进度" />
            <template v-if="state.zip">
              <div class="flex flex-wrap justify-between gap-1 pt-2 text-xs text-zinc-600">
                <span>总进度</span>
                <span class="tabular-nums">{{ formatResourceSize(state.progress.totalReceived) }} / {{ formatResourceSize(control.totalBytes) }}</span>
              </div>
              <progress class="archive-progress block h-2 w-full overflow-hidden rounded-full" :value="state.progress.totalReceived" :max="Math.max(control.totalBytes, 1)" aria-label="资料包处理进度" />
            </template>
          </div>
          <p v-else-if="state.ready || state.saved" role="status" class="flex items-center gap-2 text-sm">
            <CircleCheck class="h-4 w-4 shrink-0 text-emerald-600" aria-hidden="true" />
            {{ state.saved ? '已发起保存，请查看浏览器下载记录。' : state.zip ? '打包完成，请保存 ZIP。' : '下载完成，请保存文件。' }}
          </p>
          <details v-if="state.zip && state.ready" open class="rounded-lg bg-zinc-50 p-3 text-xs leading-6 text-zinc-500">
            <summary class="cursor-pointer font-medium text-zinc-700 focus-visible:rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400">下载后如何打开？</summary>
            <div class="mt-2 space-y-1">
              <p>iPhone：在“文件”中找到 ZIP，点击解压。</p>
              <p>安卓：在文件管理器的“下载”中找到 ZIP，使用解压功能。</p>
              <p>微信内无法下载时，请从菜单选择在系统浏览器打开。</p>
            </div>
          </details>
        </div>
        <p v-if="confirmDiscard && !state.saved" role="alert" class="px-5 pb-3 text-sm text-amber-800 sm:px-6">尚未保存，关闭后需要重新下载。</p>
        <footer class="flex shrink-0 flex-wrap justify-end gap-2 px-5 pb-5 sm:px-6 sm:pb-6">
          <button v-if="confirmDiscard && !state.saved" type="button" class="action" @click="state.panel = false">仍然关闭</button>
          <button v-if="state.busy" type="button" class="action" @click="state.panel = false">{{ state.zip ? '取消打包' : '取消下载' }}</button>
          <button v-else-if="state.changedPath" type="button" class="action" @click="refresh">刷新并重新选择</button>
          <button v-else-if="state.error" type="button" class="action" @click="control.retry()"><RotateCcw class="h-4 w-4" aria-hidden="true" />重试</button>
          <button v-else-if="state.ready" type="button" class="action primary" @click="control.save()"><Download class="h-4 w-4" aria-hidden="true" />{{ state.saved ? '再次保存' : state.zip ? '保存 ZIP' : '保存文件' }}</button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, useId, watch } from 'vue'
import { Archive, ChevronUp, CircleAlert, CircleCheck, Download, Files, LoaderCircle, RotateCcw, X } from 'lucide-vue-next'
import type { ArchiveController } from '@/lib/useResourceArchives'
import { formatResourceSize } from '@/lib/resourceBrowser'

const props = defineProps<{ control: ArchiveController; hideSelection?: boolean; selectionPending?: boolean }>()
const emit = defineEmits<{ refresh: [] }>()
const confirmDiscard = ref(false)
function requestClose() {
  const { ready, saved } = props.control.state
  if (ready && !saved) confirmDiscard.value = true
  else props.control.state.panel = false
}
function refresh() {
  props.control.state.panel = false
  emit('refresh')
}
const state = computed(() => props.control.state)
const showSelected = ref(false)
watch(() => state.value.selected.length, count => { if (!count) showSelected.value = false })
const busyDescription = computed(() => state.value.relayed
  ? '请保持页面打开，关闭窗口将取消任务~'
  : '请保持页面打开，关闭窗口将取消任务。')
const file = computed(() => state.value.files[state.value.progress.index])
const panel = ref<HTMLElement>()
const id = useId()
const selectionId = `archive-selection-${id}`
const titleId = `archive-panel-title-${id}`
const descriptionId = `archive-panel-description-${id}`
let previousFocus: HTMLElement | null = null
let oldOverflow = ''
let scrollLocked = false

function restorePage() {
  if (!scrollLocked) return
  document.body.style.overflow = oldOverflow
  scrollLocked = false
  if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true })
}

watch(() => props.control.state.panel, async (open) => {
  confirmDiscard.value = false
  if (open) {
    previousFocus = document.activeElement as HTMLElement
    oldOverflow = document.body.style.overflow
    scrollLocked = true
    document.body.style.overflow = 'hidden'
    await nextTick()
    if (props.control.state.panel) panel.value?.focus({ preventScroll: true })
  } else restorePage()
}, { immediate: true })

function trapFocus(event: KeyboardEvent) {
  const nodes = panel.value?.querySelectorAll<HTMLElement>('button:not(:disabled), summary, [href]')
  if (!nodes?.length) { event.preventDefault(); panel.value?.focus(); return }
  const first = nodes[0], last = nodes[nodes.length - 1]
  if (event.shiftKey && (document.activeElement === first || document.activeElement === panel.value)) { event.preventDefault(); last.focus() }
  else if (!event.shiftKey && (document.activeElement === last || document.activeElement === panel.value)) { event.preventDefault(); first.focus() }
}

onBeforeUnmount(restorePage)
</script>

<style scoped>
.action {
  display: inline-flex;
  justify-content: center;
  align-items: center;
  gap: .5rem;
  min-height: 2.5rem;
  border: 1px solid #e4e4e7;
  border-radius: .375rem;
  padding: 0 1rem;
  font-size: .875rem;
  font-weight: 500;
}
.action:hover { background: #f4f4f5; }
.primary { color: #fff; background: #09090b; border-color: transparent; }
.primary:hover { background: #27272a; }
@media (width < 40rem) { .action { width: 100%; } }

.archive-progress {
  appearance: none;
  background: #f4f4f5;
  color: #18181b;
}
.archive-progress::-webkit-progress-bar { background: #f4f4f5; border-radius: 9999px; }
.archive-progress::-webkit-progress-value { background: #18181b; border-radius: 9999px; }
.archive-progress::-moz-progress-bar { background: #18181b; border-radius: 9999px; }
</style>
