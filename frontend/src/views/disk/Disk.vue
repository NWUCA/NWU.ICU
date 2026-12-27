<template>
  <ResourcePreview v-if="previewing && contents && !loading" :key="contents.path" :file="contents" />
  <AppPageLayout v-else title="资料下载" appearance="shadcn" :class="{ 'pb-28': archives.state.selecting }">
    <template #actions>
      <RouterLink to="/upload" class="inline-flex h-10 items-center justify-center gap-2 rounded-md bg-zinc-950 px-4 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2">
        <Upload class="h-4 w-4" aria-hidden="true" />分享资料
      </RouterLink>
    </template>
    <nav aria-label="资料目录" class="mb-5 flex items-start justify-between gap-3">
      <ol class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-2 text-sm">
        <li><RouterLink to="/disk" class="inline-flex items-center gap-1.5 rounded-sm text-zinc-500 transition-colors hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400"><House class="h-4 w-4" aria-hidden="true" />全部资料</RouterLink></li>
        <li v-for="(crumb, index) in breadcrumbs" :key="crumb.path" class="flex min-w-0 items-center gap-2">
          <ChevronRight class="h-4 w-4 shrink-0 text-zinc-400" />
          <span v-if="index === breadcrumbs.length - 1" aria-current="page" class="break-all text-zinc-700">{{ crumb.name }}</span>
          <RouterLink v-else :to="resourcePageUrl(crumb.path)" class="break-all rounded-sm text-zinc-500 transition-colors hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400">{{ crumb.name }}</RouterLink>
        </li>
      </ol>
      <button type="button" class="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-zinc-200 bg-white text-zinc-500 shadow-sm transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:pointer-events-none disabled:opacity-50" aria-label="刷新目录" :disabled="loading || pageLoading" @click="loadContents()">
        <RefreshCw class="h-4 w-4" :class="{ 'animate-spin': loading || pageLoading }" />
      </button>
    </nav>
    <div v-if="loading" role="status" class="flex min-h-64 flex-col items-center justify-center gap-3 rounded-xl border border-zinc-200 bg-white text-sm text-zinc-500">
      <LoaderCircle class="h-5 w-5 animate-spin" aria-hidden="true" />正在加载资料…
    </div>
    <section v-else-if="error" role="alert" class="rounded-xl border border-zinc-200 bg-white px-5 py-14 text-center shadow-sm">
      <CircleAlert class="mx-auto h-6 w-6 text-red-500" aria-hidden="true" />
      <p class="mt-4 text-sm font-medium text-zinc-950">{{ error }}</p>
      <div class="mt-6 flex flex-wrap justify-center gap-2 text-sm">
        <RouterLink v-if="loginRequired" :to="{ path: '/login', query: { redirect: route.fullPath } }" class="inline-flex h-10 items-center justify-center rounded-md bg-zinc-950 px-4 font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2">登录后访问</RouterLink>
        <button type="button" class="inline-flex h-10 items-center justify-center gap-2 rounded-md border border-zinc-200 bg-white px-4 font-medium shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="loadContents()"><RefreshCw class="h-4 w-4" aria-hidden="true" />重新加载</button>
        <RouterLink to="/disk" class="inline-flex h-10 items-center justify-center rounded-md border border-zinc-200 bg-white px-4 font-medium shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2">返回全部资料</RouterLink>
      </div>
    </section>
    <template v-else-if="contents">
      <section v-if="contents.type === 'file'" aria-label="文件详情" class="mb-6 rounded-xl border border-zinc-200 bg-white p-6 text-center shadow-sm sm:p-12">
        <span class="mx-auto flex h-16 w-16 items-center justify-center rounded-xl border border-zinc-200 bg-zinc-50"><FileText class="h-7 w-7 text-zinc-500" aria-hidden="true" /></span>
        <h2 class="mt-5 break-all text-xl font-semibold text-zinc-900">{{ contents.name }}</h2>
        <p class="mt-3 text-sm text-zinc-500">{{ formatResourceSize(contents.size) }} · {{ formatDate(contents.modified_at) }}</p>
        <div class="mt-7 flex flex-wrap justify-center gap-3">
          <button type="button" class="inline-flex h-10 items-center justify-center gap-2 rounded-md bg-zinc-950 px-4 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="archives.submit(contents)"><Download class="h-4 w-4" aria-hidden="true" />下载文件</button>
          <button v-if="canPreview" type="button" class="inline-flex h-10 items-center justify-center gap-2 rounded-md border border-zinc-200 bg-white px-4 text-sm font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="openPreview(contents.path)"><ExternalLink class="h-4 w-4" aria-hidden="true" />打开预览</button>
          <button type="button" class="inline-flex h-10 items-center justify-center gap-2 rounded-md border border-zinc-200 bg-white px-4 text-sm font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="copyLink"><Link class="h-4 w-4" aria-hidden="true" />复制链接</button>
        </div>
        <p v-if="previewError" role="status" class="mx-auto mt-5 max-w-lg rounded-md border border-amber-200 bg-amber-50/50 px-4 py-3 text-sm text-amber-700">{{ previewError }}</p>
        <p v-if="!canPreview" class="mt-5 text-sm text-zinc-400">此格式请下载后使用相应软件打开。</p>
        <img v-if="isImage && imagePreviewUrl" :key="imagePreviewUrl" :src="imagePreviewUrl" :alt="contents.name" class="mx-auto mt-8 max-h-[70vh] max-w-full rounded-md object-contain" @error="previewUnavailable" />
      </section>
      <section v-if="contents.readme && readmeHtml !== ''" aria-label="目录说明" class="mb-6 rounded-xl border border-zinc-200 bg-white px-5 py-4 shadow-sm sm:px-7 sm:py-5">
        <div class="flex items-center justify-between gap-3">
          <h2 class="inline-flex items-center gap-2 text-sm font-medium text-zinc-900"><BookOpen class="h-4 w-4 text-zinc-500" aria-hidden="true" />目录说明</h2>
          <button type="button" :aria-expanded="!readmeCollapsed" aria-controls="resource-readme-content" class="inline-flex h-8 shrink-0 items-center gap-1 rounded-md px-2 text-xs font-medium text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="toggleReadme">
            {{ readmeCollapsed ? '展开' : '收起' }}
            <ChevronDown aria-hidden="true" class="h-4 w-4 transition-transform" :class="{ 'rotate-180': !readmeCollapsed }" />
          </button>
        </div>
        <div v-show="!readmeCollapsed" id="resource-readme-content" :key="readmeHtml" ref="readmeContent" :aria-busy="!readmeCollapsed && readmeHtml === undefined" class="resource-readme prose prose-sm prose-zinc mt-4 max-w-none prose-headings:font-semibold prose-a:text-zinc-900 prose-a:underline-offset-4" v-html="readmeHtml" @click="followReadmeLink" @error.capture="readmeImageUnavailable" />
      </section>
      <p v-if="contents.readme_warning || readmeError" role="status" class="mb-4 rounded-md border border-amber-200 bg-amber-50/50 px-4 py-3 text-sm text-amber-700">{{ contents.readme_warning || readmeError }}</p>
      <section v-if="contents.type === 'directory'" ref="listing" aria-label="文件列表" class="scroll-mt-20 overflow-hidden rounded-xl border border-zinc-200 bg-white shadow-sm">
        <div class="flex flex-wrap items-center justify-between gap-3 border-b border-zinc-200 p-4 sm:px-5">
          <div class="flex flex-wrap items-center gap-3 text-sm">
            <span v-if="!searching" class="text-zinc-500">{{ directoryCount }} 个文件夹 · {{ fileCount }} 个文件</span>
            <span v-else-if="!searchError" class="text-zinc-500">{{ searchLoading ? '正在搜索…' : `共 ${searchTotal} 条搜索结果` }}</span>
            <template v-if="archives.state.selecting">
              <button type="button" :disabled="archives.state.busy" class="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-md border border-zinc-200 bg-white px-3 text-sm font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:pointer-events-none disabled:opacity-50" @click="archives.state.selecting = false; archives.state.selected = []"><X aria-hidden="true" class="h-4 w-4 shrink-0" />取消选择</button>
            </template>
            <button v-else type="button" class="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-md border border-zinc-200 bg-white px-3 text-sm font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="archives.startSelection()"><Download aria-hidden="true" class="h-4 w-4 shrink-0" />批量下载</button>
          </div>
          <div class="flex w-full items-center gap-2 sm:w-auto">
            <div class="relative min-w-0 flex-1 sm:w-60">
              <Search class="pointer-events-none absolute left-3 top-2.5 h-4 w-4 text-zinc-400" />
              <input :value="filter" type="search" maxlength="200" aria-label="全局搜索资料" placeholder="搜索资料…" class="h-9 w-full rounded-md border border-zinc-200 bg-white pl-9 pr-3 text-sm shadow-sm placeholder:text-zinc-400 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @input="updateFilter" @keydown.enter.prevent="queueSearch(0)" />
            </div>
          </div>
        </div>
        <div class="resource-row min-h-11 border-b border-zinc-200 bg-zinc-50/70 px-4 text-xs font-medium text-zinc-500 sm:px-5">
          <div v-for="column in sortColumns" :key="column.key" class="flex min-w-0 items-center gap-2" :class="{ 'justify-end': column.key === 'size' }">
            <input v-if="column.key === 'name' && archives.state.selecting" type="checkbox" class="h-4 w-4 shrink-0 rounded border-zinc-300 accent-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" aria-label="全选本页文件" :checked="archives.pageSelected" :indeterminate="archives.pagePartiallySelected" :disabled="archives.state.busy || !pagedEntries.some(entry => entry.type === 'file')" @change="toggleArchivePage" />
            <button type="button" :data-sort="column.key" :aria-label="sortLabel(column.key, column.label)" class="inline-flex min-h-11 items-center gap-0.5 whitespace-nowrap rounded transition-colors hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" :class="{ 'text-zinc-950': sort === column.key }" @click="toggleSort(column.key)">
              {{ column.label }}<component :is="sort === column.key ? (sortDirection === 'asc' ? ArrowUp : ArrowDown) : ArrowUpDown" aria-hidden="true" class="h-3 w-3 shrink-0" :class="{ 'text-zinc-400': sort !== column.key }" />
            </button>
          </div><span />
        </div>
        <RouterLink v-if="currentPath !== '/'" :to="resourcePageUrl(parentPath)" class="flex items-center gap-3 border-b border-zinc-100 px-4 py-3 text-sm text-zinc-500 transition-colors hover:bg-zinc-50 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-zinc-400 sm:px-5">
          <CornerLeftUp class="h-5 w-5" />返回上一级
        </RouterLink>
        <p v-if="pageLoading" role="status" class="px-5 py-8 text-center text-sm text-zinc-500">正在加载本页…</p>
        <p v-else-if="searching && searchLoading" role="status" class="px-5 py-8 text-center text-sm text-zinc-500">正在搜索全部资料…</p>
        <div v-else-if="searching && searchError" role="alert" class="px-5 py-8 text-center text-sm text-red-600">{{ searchError }} <button type="button" class="ml-2 rounded-sm font-medium text-zinc-700 underline underline-offset-4 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="queueSearch(0)">重试搜索</button></div>
        <ul v-else>
          <li v-for="entry in pagedEntries" :key="entry.path" class="resource-row resource-entry group relative border-b border-zinc-100 px-4 py-3 transition-colors last:border-b-0 hover:bg-zinc-50 sm:px-5">
            <label v-if="archives.state.selecting && entry.type === 'file'" class="resource-entry-name flex min-h-9 min-w-0 cursor-pointer items-center gap-3 text-sm text-zinc-900">
              <input type="checkbox" class="h-4 w-4 shrink-0 rounded border-zinc-300 accent-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" :aria-label="entryActionLabel('选择', entry)" :checked="archives.state.selected.some(item => item.path === entry.path)" :disabled="archives.state.busy" @change="toggleArchiveFile($event, entry)" />
              <span class="min-w-0 break-all">{{ entry.name }}<span v-if="searching" class="mt-1 block text-xs text-zinc-500">{{ entryParent(entry.path) }}</span></span>
            </label>
            <RouterLink v-else :to="resourcePageUrl(entry.path)" :data-entry="entry.path" @click="rememberEntry(entry.path, $event)" class="resource-entry-name flex min-h-9 min-w-0 items-center gap-3 rounded-sm text-sm text-zinc-900 after:absolute after:inset-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400">
              <span class="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-zinc-100"><component :is="entry.type === 'directory' ? Folder : FileText" class="h-4 w-4 text-zinc-500" aria-hidden="true" /></span>
              <span class="min-w-0 break-all">{{ entry.name }}<span v-if="searching" class="mt-1 block text-xs text-zinc-500">{{ entryParent(entry.path) === currentPath ? '当前目录' : entryParent(entry.path) }}</span></span>
            </RouterLink>
            <div class="resource-entry-meta" :class="{ 'resource-selection-meta': archives.state.selecting && entry.type === 'file' }">
              <time :datetime="entry.modified_at || undefined" class="text-xs text-zinc-500">{{ formatDate(entry.modified_at) }}</time>
              <span class="text-right text-xs tabular-nums text-zinc-500">{{ formatResourceSize(entry.size) }}</span>
            </div>
            <button v-if="entry.type === 'file'" type="button" :aria-label="entryActionLabel('下载', entry)" class="resource-entry-action relative inline-flex h-8 w-8 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="archives.submit(entry)"><Download class="h-4 w-4" aria-hidden="true" /></button>
            <ChevronRight v-else class="resource-entry-action h-4 w-4 justify-self-center text-zinc-400" aria-hidden="true" />
          </li>
        </ul>
        <div v-if="!totalEntries && !searchLoading && !searchError" role="status" class="flex flex-col items-center justify-center px-5 py-14 text-sm text-zinc-500">
          <FolderOpen class="mb-3 h-6 w-6 text-zinc-400" aria-hidden="true" />{{ searching ? '没有找到匹配的资料，试试其他关键词。' : '这个目录还没有资料。' }}
        </div>
        <div class="flex flex-wrap items-center justify-between gap-3 border-t border-zinc-200 px-5 py-4 text-xs text-zinc-500">
          <span>{{ searching ? (searchLoading ? '搜索中…' : searchError ? '搜索未完成' : `全局找到 ${totalEntries} 项`) : '资料仅供学习交流，请勿用于商业用途。' }}</span>
        </div>
      </section>
      <div v-if="contents.type === 'directory' && pageCount > 1" class="mt-8 flex justify-center"><ReviewPagination :page="displayPage" :page-count="pageCount" @update:page="changePage" /></div>
    </template>
    <ResourceArchivePanel :control="archives" :hide-selection="contents?.type !== 'directory'" :selection-pending="pageLoading || searchLoading || !!searchError" @refresh="loadContents()" />
  </AppPageLayout>
</template>

<script setup lang="ts">
import { requestErrorMessage } from '@/lib/requestSignal'
import { computed, inject, nextTick, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { startDirectoryRender } from '@/lib/pagePerformance'
import { useDirectoryListing, type SortKey } from './useDirectoryListing'
import { useReadmeImages } from './useReadmeImages'
import { useRoute, useRouter } from 'vue-router'
import { ArrowDown, ArrowUp, ArrowUpDown, BookOpen, ChevronDown, ChevronRight, CircleAlert, CornerLeftUp, Download, ExternalLink, FileText, Folder, FolderOpen, House, Link, LoaderCircle, RefreshCw, Search, Upload, X } from 'lucide-vue-next'
import AppPageLayout from '@/components/layout/AppPageLayout.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import ResourceArchivePanel from '@/components/disk/ResourceArchivePanel.vue'
import ResourcePreview from './ResourcePreview.vue'
import { previewMime } from './previewMime'
import { supportsResourceTransfer } from '@/lib/resourceTransferClient'
import { useResourceArchives } from '@/lib/useResourceArchives'
import {
  formatResourceSize, isResourceImage, newResourceTransferUrl, resourcePageUrl, resourceMetadata, resourceThumbnailUrl,
  takeResourceBootstrap, takeResourceSearchBootstrap, type ResourceContents, type ResourceEntry, type ResourceSearchPage,
} from '@/lib/resourceBrowser'
import { setPageMetadata } from '@/lib/pageMetadata'
import { readReadmePreference, resourceDocumentKey, saveReadmePreference } from '@/lib/resourceDocument'
import { api } from '@/lib/requests'
import { useShadcnToast } from '@/lib/useShadcnToast'

const route = useRoute()
const router = useRouter()
const toast = useShadcnToast()
const currentPath = computed(() => {
  const parts = route.params.path
  return '/' + (Array.isArray(parts) ? parts.join('/') : parts || '')
})
const parentPath = computed(() => currentPath.value.slice(0, currentPath.value.lastIndexOf('/')) || '/')
const breadcrumbs = computed(() => {
  const parts = currentPath.value.split('/').filter(Boolean)
  return parts.map((name, index) => ({ name, path: '/' + parts.slice(0, index + 1).join('/') }))
})
const listing = ref<HTMLElement>()
const contents = shallowRef<ResourceContents | null>(null)
const canPreview = computed(() => !!previewMime(contents.value?.name || ''))
const previewing = computed(() => contents.value?.type === 'file' && canPreview.value && route.query.preview === '1')
const {
  sort, sortDirection, page, params, browseUrl, serverPaged, entries,
  directoryCount, fileCount, total, pageSize, currentEntries,
} = useDirectoryListing(contents, currentPath)
const pageLoading = ref(false)
let loadedUrl = ''
let returnTarget: { location: string; path: string } | undefined
function rememberEntry(path: string, event: MouseEvent) {
  if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
  returnTarget = { location: route.fullPath, path }
}
async function restoreEntry() {
  if (!returnTarget || returnTarget.location !== route.fullPath) return
  const { location, path } = returnTarget
  returnTarget = undefined
  await nextTick()
  if (route.fullPath !== location) return
  const row = [...(listing.value?.querySelectorAll<HTMLElement>('[data-entry]') ?? [])].find(node => node.dataset.entry === path)
  row?.focus({ preventScroll: true })
  row?.scrollIntoView?.({ block: 'center' })
}
const readmeHtml = ref<string>()
const readmeError = ref('')
const readmeContent = ref<HTMLElement>()
const initialDocument = inject(resourceDocumentKey, undefined)
const readmeCollapsed = ref(readReadmePreference())
const readmeSource = computed(() => previewing.value ? null : contents.value)
// The listing and downloads are usable while the optional renderer loads.
// Preserve a rendered README on pagination, but discard late work on navigation.
watch([readmeSource, readmeCollapsed], async ([data, collapsed], [previous], onCleanup) => {
  if (!data || !previous || data.path !== previous.path || data.type !== previous.type ||
      data.readme !== previous.readme || data.download_gate_enabled !== previous.download_gate_enabled) {
    readmeHtml.value = undefined
    readmeError.value = ''
  }
  if (!data?.readme || collapsed || readmeHtml.value !== undefined) return
  let cancelled = false
  onCleanup(() => { cancelled = true })
  try {
    const { renderResourceReadme } = await import('@/lib/resourceReadme')
    if (cancelled) return
    const html = await renderResourceReadme(data.readme, data.type === 'directory' ? data.path : parentPath.value, data.download_gate_enabled)
    if (!cancelled) readmeHtml.value = html
  } catch {
    if (cancelled) return
    readmeHtml.value = ''
    readmeError.value = '目录说明暂时无法显示，请刷新目录重试。'
  }
}, { flush: 'sync' })
useReadmeImages(readmeContent, readmeCollapsed, computed(() => !!contents.value?.download_gate_enabled), authorizeResource)
function toggleReadme() {
  readmeCollapsed.value = !readmeCollapsed.value
  saveReadmePreference(readmeCollapsed.value)
}
const error = ref('')
const loginRequired = ref(false)
const loading = ref(true)
const filter = ref('')
const sortColumns: { key: SortKey; label: string }[] = [{ key: 'name', label: '名称' }, { key: 'modified', label: '修改时间' }, { key: 'size', label: '大小' }]
function toggleSort(key: SortKey) {
  sortDirection.value = sort.value === key ? (sortDirection.value === 'asc' ? 'desc' : 'asc') : (key === 'name' ? 'asc' : 'desc')
  sort.value = key
  page.value = 1
  saveListingLocation()
}
function sortLabel(key: SortKey, label: string) {
  return sort.value === key ? `${label}，当前${sortDirection.value === 'asc' ? '正序' : '倒序'}，点击切换` : `按${label}排序`
}
function saveListingLocation() {
  const query = { ...route.query }
  for (const key of ['q', 'sort', 'direction', 'page']) delete query[key]
  if (filter.value) query.q = filter.value
  if (sort.value !== 'name') query.sort = sort.value
  if (sortDirection.value !== (sort.value === 'name' ? 'asc' : 'desc')) query.direction = sortDirection.value
  if (page.value > 1) query.page = String(page.value)
  // Update this listing's history entry; opening a result pushes a separate entry.
  void router.replace({ path: route.path, query, hash: route.hash })
}
function updateFilter(event: Event) {
  filter.value = (event.target as HTMLInputElement).value
  page.value = 1
  saveListingLocation()
}
function changePage(value: number) {
  page.value = value
  saveListingLocation()
  listing.value?.scrollIntoView?.({ block: 'start' })
}
const previewError = ref('')
const imagePreviewUrl = ref('')
let controller: AbortController | undefined
const searching = computed(() => !!filter.value.trim())
const searchEntries = shallowRef<ResourceEntry[]>([])
const searchTotal = ref(0)
const searchLoading = ref(false)
const searchError = ref('')
let searchController: AbortController | undefined
let searchVersion = 0
let searchTimer: ReturnType<typeof setTimeout> | undefined
const entryParent = (path: string) => path.slice(0, path.lastIndexOf('/')) || '/'
function entryActionLabel(action: string, entry: ResourceEntry) {
  return `${action} ${entry.name}` + (searching.value ? `，所在目录 ${entryParent(entry.path)}` : '')
}

function searchParams() {
  return { q: filter.value.trim(), ...params.value }
}
function searchLimitMessage(seconds: number) {
  return Number.isSafeInteger(seconds) && seconds > 0
    ? `搜索过于频繁，请在 ${seconds} 秒后重试。`
    : '搜索过于频繁，请稍后重试。'
}
function showSearchResults(data: ResourceSearchPage) {
  archives.reconcile(data.entries, data.entries.length === data.total_count, filter.value.trim())
  searchEntries.value = data.entries
  searchTotal.value = data.total_count
  searchLoading.value = false
  void restoreEntry()
}
function resetSearch() {
  clearTimeout(searchTimer)
  searchController?.abort()
  const version = ++searchVersion
  searchEntries.value = []; searchTotal.value = 0; searchError.value = ''
  searchLoading.value = searching.value
  return version
}
function queueSearch(delay = 600) {
  const version = resetSearch()
  if (!searching.value) {
    if (contents.value?.type === 'directory') archives.reconcile(entries.value, !serverPaged.value, '')
    return
  }
  searchTimer = setTimeout(async () => {
    const active = new AbortController(); searchController = active
    try {
      const params = new URLSearchParams({ ...searchParams(), clamp_page: '1' })
      const response = await fetch(`/api/resources/search/?${params}`, { signal: active.signal })
      if (response.status === 429) throw new Error(searchLimitMessage(Number(response.headers.get('Retry-After'))))
      if (!response.ok) throw new Error(response.status === 401 ? '请登录后重新搜索。' : response.status === 404 ? '当前目录不存在或无权访问，请刷新目录。' : '搜索暂时不可用，请稍后重试。')
      const data = (await response.json()).contents as ResourceSearchPage
      if (version !== searchVersion) return
      showSearchResults(data)
    } catch (cause) {
      if (version === searchVersion && !active.signal.aborted) searchError.value = requestErrorMessage(cause, '搜索失败。')
    } finally { if (version === searchVersion) searchLoading.value = false }
  }, delay)
}

async function loadContents(keepListing = false) {
  const finishDirectoryRender = startDirectoryRender()
  const url = browseUrl.value
  resetSearch()
  const bootstrap = takeResourceBootstrap(currentPath.value)
  const firstView = bootstrap && initialDocument
  if (firstView) readmeCollapsed.value = firstView.readmeCollapsed
  let noindex = false
  controller?.abort()
  controller = new AbortController()
  const { signal } = controller
  loading.value = !keepListing
  pageLoading.value = keepListing
  error.value = ''
  loginRequired.value = false
  if (!keepListing) {
    previewError.value = ''
    imagePreviewUrl.value = ''
    contents.value = null
    setPageMetadata({ title: '资料下载' })
  }
  try {
    let data = bootstrap
    if (!data) {
      const response = await fetch(url, { signal })
      if (signal.aborted) return
      if (!response.ok) {
        noindex = [400, 401, 403, 404, 410].includes(response.status)
        loginRequired.value = response.status === 401
        throw new Error(response.status === 401 ? '此目录需要登录后访问。' : response.status === 404 ? '这个资料不存在、已移动或无权访问。' : response.status === 400 ? '资料路径不合法。' : '暂时无法读取资料，请稍后重试。')
      }
      data = (await response.json()).contents as ResourceContents
    }
    if (signal.aborted) return
    loadedUrl = url
    contents.value = data
    if (data.type === 'directory') {
      archiveDirectory.value = data.path
      if (!searching.value) {
        archives.reconcile(entries.value, !serverPaged.value, '')
        void restoreEntry()
      }
    } else {
      archives.reconcile([data], false)
    }
    if (previewing.value) {
      // The preview loads the original. Avoid a second thumbnail or README request.
      setPageMetadata({ ...resourceMetadata(data), noindex: true })
      return
    }
    setPageMetadata(resourceMetadata(data))
    const search = takeResourceSearchBootstrap(searchParams())
    if (data.type === 'directory' && searching.value) {
      if (!bootstrap || !search) queueSearch(0)
      else if ('retryAfter' in search) {
        searchLoading.value = false
        searchError.value = searchLimitMessage(search.retryAfter)
      } else showSearchResults(search)
    }
    if (data.type === 'file' && isImage.value) {
      if (data.download_gate_enabled) void authorizeImagePreview(data.path, signal)
      else imagePreviewUrl.value = resourceThumbnailUrl(data.path)
    }
  } catch (reason) {
    if (!signal.aborted) {
      contents.value = null
      error.value = requestErrorMessage(reason, '加载资料失败。')
      setPageMetadata({ title: loginRequired.value ? '资料需要登录' : '资料暂不可用', noindex })
    }
  } finally {
    if (!signal.aborted) {
      loading.value = false
      pageLoading.value = false
    }
  }
  await nextTick()
  if (signal.aborted) return
  if (firstView?.scrollTop) window.scrollTo(0, firstView.scrollTop)
  if (contents.value?.type === 'directory' && !searching.value) {
    finishDirectoryRender(bootstrap ? 'bootstrap' : 'api')
  }
}

const totalEntries = computed(() => searching.value ? searchTotal.value : total.value)
const pageCount = computed(() => Math.max(1, Math.ceil(totalEntries.value / pageSize.value)))
const displayPage = computed(() => searching.value || pageLoading.value ? page.value : contents.value?.page ?? page.value)
const pagedEntries = computed(() => {
  if (searching.value) return searchEntries.value
  return pageLoading.value ? [] : currentEntries.value
})
// File details share this route. Only a loaded directory changes the selection scope.
const archiveDirectory = ref('')
const archives = useResourceArchives(pagedEntries, archiveDirectory)
function toggleArchivePage(event: Event) {
  archives.selectPage()
  const checkbox = event.target as HTMLInputElement
  checkbox.checked = archives.pageSelected
  checkbox.indeterminate = archives.pagePartiallySelected
}
function toggleArchiveFile(event: Event, entry: ResourceEntry) {
  archives.toggle(entry)
  // Restore the native checkbox when a size/count limit rejects the selection.
  ;(event.target as HTMLInputElement).checked = archives.state.selected.some(item => item.path === entry.path)
}
const isImage = computed(() => isResourceImage(contents.value?.name || ''))
const resourceDate = new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit', timeZone: 'Asia/Shanghai' })
function formatDate(date: string | null) {
  if (!date || Number.isNaN(Date.parse(date))) return '—'
  return resourceDate.format(new Date(date))
}

async function authorizeResource(path: string, inline: boolean, signal?: AbortSignal) {
  const response = await api.post({ url: '/api/resources/file/authorize/', query: { path, inline }, options: { signal } })
  if (response.status !== 200) throw new Error(response.errors?.[0]?.err_msg || '暂时无法打开资料')
  return response.content
}

function previewUnavailable() {
  imagePreviewUrl.value = ''
  previewError.value = '暂无缩略图，可点击“打开预览”查看原图。'
}

function readmeImageUnavailable(event: Event) {
  const image = event.target
  if (!(image instanceof HTMLImageElement) || !image.src || image.closest('a')) return
  const url = new URL(image.src)
  const path = url.searchParams.get('path')
  if (url.origin !== window.location.origin || url.pathname !== '/api/resources/file/' || !path) return
  const link = document.createElement('a')
  link.href = resourcePageUrl(path)
  link.textContent = image.alt || '查看图片'
  image.replaceWith(link)
}

async function authorizeImagePreview(path: string, signal: AbortSignal) {
  try {
    const { url } = await authorizeResource(path, true, signal)
    if (!signal.aborted) imagePreviewUrl.value = resourceThumbnailUrl(path, url)
  } catch {
    if (!signal.aborted) previewError.value = '图片预览暂不可用，可点击打开预览重试。'
  }
}

async function openPreview(path: string) {
  const previewWindow = window.open('', '_blank')
  if (previewWindow) previewWindow.opener = null
  function navigate(url: string) {
    if (previewWindow) previewWindow.location.href = url
    else window.location.assign(url)
  }
  try {
    // Use a full navigation so the preview document has its own scoped CSP.
    if (supportsResourceTransfer()) return navigate(resourcePageUrl(path) + '?preview=1')
    const url = contents.value?.download_gate_enabled
      ? (await authorizeResource(path, true)).url
      : newResourceTransferUrl(path, true)
    navigate(url)
  } catch (cause) {
    previewWindow?.close()
    toast.error(requestErrorMessage(cause, '资料访问失败，请稍后重试'))
  }
}

async function copyLink() {
  try {
    await navigator.clipboard.writeText(window.location.href)
    toast.success('链接已复制')
  } catch {
    toast.error('复制失败，请复制浏览器地址栏中的链接。')
  }
}
function followReadmeLink(event: MouseEvent) {
  const anchor = (event.target as Element).closest('a')
  if (!anchor || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
  const href = anchor.getAttribute('href') || ''
  if (href.startsWith('/disk/')) { event.preventDefault(); void router.push(href) }
}
watch(() => route.fullPath, (_fullPath, previous) => {
  const queryText = (key: string) => typeof route.query[key] === 'string' ? route.query[key] as string : ''
  filter.value = Array.from(queryText('q')).slice(0, 200).join('')
  const key = queryText('sort')
  sort.value = key === 'size' || key === 'modified' ? key : 'name'
  const direction = queryText('direction')
  sortDirection.value = direction === 'asc' || direction === 'desc' ? direction : (sort.value === 'name' ? 'asc' : 'desc')
  const rawPage = queryText('page')
  const requestedPage = /^[0-9]{1,16}$/.test(rawPage) ? Number(rawPage) : 1
  page.value = Number.isSafeInteger(requestedPage) && requestedPage > 0 ? requestedPage : 1
  if (previous === undefined || router.resolve(previous).path !== route.path) {
    void loadContents()
  } else {
    const prior = router.resolve(previous).query
    const keywordChanged = filter.value.trim() !== String(prior.q ?? '').trim()
    if (keywordChanged || ['sort', 'direction', 'page'].some(key => prior[key] !== route.query[key])) {
      if (!contents.value) {
        void loadContents()
      } else if (!searching.value && serverPaged.value && loadedUrl !== browseUrl.value) {
        void loadContents(true)
      } else {
        if (pageLoading.value) {
          controller?.abort()
          pageLoading.value = false
        }
        queueSearch(keywordChanged ? 600 : 0)
      }
    }
  }
}, { immediate: true })
onBeforeUnmount(() => { controller?.abort(); searchVersion++; searchController?.abort(); clearTimeout(searchTimer) })
</script>

<style scoped>
.resource-row { display: grid; grid-template-columns: minmax(0, 1fr) 64px 56px 32px; align-items: center; gap: 8px; }
.resource-entry-meta { display: contents; }
@media (max-width: 639px) {
  .resource-entry { grid-template-columns: minmax(0, 1fr) 32px; gap: 4px 12px; }
  .resource-entry-name { grid-column: 1; grid-row: 1; }
  .resource-entry-meta { display: flex; grid-column: 1; grid-row: 2; flex-wrap: wrap; gap: 4px 12px; padding-left: 48px; }
  .resource-selection-meta { padding-left: 28px; }
  .resource-entry-action { grid-column: 2; grid-row: 1 / span 2; }
}
@media (min-width: 640px) { .resource-row { grid-template-columns: minmax(0, 1fr) 110px 85px 32px; gap: 20px; } }
.resource-readme { overflow-wrap: anywhere; }
.resource-readme :deep(pre) { overflow-x: auto; }
.resource-readme :deep(table) { display: block; max-width: 100%; overflow-x: auto; }
.resource-readme :deep(img) { max-width: 100%; height: auto; }
</style>
