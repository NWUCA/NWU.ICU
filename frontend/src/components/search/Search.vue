<template>
  <div class="flex h-[min(36rem,calc(100dvh-2rem))] flex-col overflow-hidden rounded-xl bg-white text-zinc-950">
    <header class="shrink-0 border-b border-zinc-200 px-4 py-3 sm:px-5">
      <h2 class="sr-only">全局搜索</h2>
      <div class="flex items-center gap-3">
        <form class="relative min-w-0 flex-1" role="search" @submit.prevent="submitSearch">
          <Search class="pointer-events-none absolute left-0 top-1/2 h-5 w-5 -translate-y-1/2 text-zinc-400" aria-hidden="true" />
          <input
            ref="searchInput"
            v-model="searchQuery"
            type="search"
            aria-label="搜索关键词"
            placeholder="搜索课程、评价、教师或资源…"
            class="h-10 w-full rounded-md bg-white pl-8 pr-2 text-sm outline-none placeholder:text-zinc-400 focus-visible:ring-2 focus-visible:ring-zinc-200 disabled:opacity-50"
            enterkeyhint="search"
            autocomplete="off"
            :disabled="showAddCourseModal || checkingLogin"
            @input="scheduleSearch"
            @compositionstart="cancelSearch"
            @keydown.down="focusResult($event, 1)"
            @keydown.up="focusResult($event, -1)"
            @keydown.enter="handleSearchKeydown"
          />
        </form>
        <button type="button" aria-label="关闭搜索" :disabled="showAddCourseModal || checkingLogin"
          class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:cursor-not-allowed disabled:opacity-50"
          @click="closeSearch">
          <X class="h-4 w-4" aria-hidden="true" />
        </button>
      </div>
    </header>
    <div class="shrink-0 border-b border-zinc-100 px-4 py-3 sm:px-5">
      <div role="tablist" aria-label="搜索分类" class="flex gap-1 rounded-md bg-zinc-100 p-1">
        <button v-for="tab in searchTabs" :id="`${searchId}-tab-${tab}`" :key="tab" type="button" role="tab"
          :aria-selected="activeTab === tab" :aria-controls="`${searchId}-results`" :tabindex="activeTab === tab ? 0 : -1"
          :disabled="showAddCourseModal || checkingLogin"
          :class="['inline-flex h-8 min-w-0 flex-1 items-center justify-center rounded-sm px-2 text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400', activeTab === tab ? 'bg-white text-zinc-950 shadow-sm' : 'text-zinc-500 hover:text-zinc-950']"
          @click="handleTabClick(tab)" @keydown="handleTabKeydown($event, tab)">
          {{ searchTypeTooltip[tab] }}
        </button>
      </div>
      <div v-if="activeTab === searchEnums.resource" class="mt-3">
        <div role="group" aria-label="资源类型" class="flex gap-1">
          <button v-for="kind in resourceKinds" :key="kind.value" type="button" :aria-pressed="resourceKind === kind.value"
            :class="['inline-flex h-7 items-center rounded-md border px-2.5 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400', resourceKind === kind.value ? 'border-zinc-950 bg-zinc-950 text-white' : 'border-zinc-200 bg-white text-zinc-500 hover:bg-zinc-50 hover:text-zinc-950']"
            @click="handleResourceKindClick(kind.value)">{{ kind.label }}</button>
        </div>
      </div>
    </div>
    <div :id="`${searchId}-results`" role="tabpanel" :aria-labelledby="`${searchId}-tab-${activeTab}`" :aria-busy="searchLoading || scrollLoading"
      class="flex min-h-0 flex-1 flex-col">
      <div v-if="!searchLoading && searchResults?.rows.length" ref="scrollContainer" role="region" aria-label="搜索结果"
        class="min-h-0 flex-1 divide-y divide-zinc-100 overflow-y-auto overscroll-contain" @scroll="handleScroll"
        @keydown.down="focusResult($event, 1)" @keydown.up="focusResult($event, -1)">
        <button v-if="searchResults.firstPage > 1" type="button" :aria-disabled="scrollLoading"
          class="block w-full py-3 text-sm text-zinc-600 hover:bg-zinc-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-zinc-400"
          @click="handleSearch({ direction: 'previous', event: $event })">
          <span v-if="searchError && paging === 'previous'" class="mr-2 text-red-600" role="alert">{{ searchError }}</span>
          {{ scrollLoading && paging === 'previous' ? '加载中…' : '加载上一页' }}
        </button>
        <template v-for="(row, index) in searchResults.rows" :key="row.key">
          <SearchResultReview v-if="activeTab === searchEnums.review" :review="row.item as ReviewSearchResult" @close="openResult(index)" />
          <SearchResultCourse v-else-if="activeTab === searchEnums.course" :course="row.item as CourseSearchResult" @close="openResult(index)" />
          <SearchResultTeacher v-else-if="activeTab === searchEnums.teacher" :teacher="row.item as TeacherSearchResult" @close="openResult(index)" />
          <SearchResultResource v-else :resource="row.item as ResourceSearchResult" @close="openResult(index)" />
        </template>
        <div v-if="searchResults.lastPage < searchResults.totalPages" class="flex items-center justify-center gap-3">
          <span v-if="searchError && paging === 'next'" class="pl-4 text-sm text-red-600" role="alert">{{ searchError }}</span>
          <button type="button" :aria-disabled="scrollLoading"
            class="flex flex-1 items-center justify-center gap-2 py-3 text-sm text-zinc-600 hover:bg-zinc-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-zinc-400"
            @click="handleSearch({ direction: 'next', event: $event })">
            <span v-if="scrollLoading && paging === 'next'" class="inline-flex items-center gap-2" role="status">
              <LoaderCircle class="h-4 w-4 animate-spin" aria-hidden="true" />加载更多…
            </span>
            <template v-else>{{ searchError && paging === 'next' ? '重试' : '加载下一页' }}</template>
          </button>
        </div>
      </div>
      <div v-else class="flex min-h-0 flex-1 flex-col items-center justify-center overflow-y-auto px-6 py-8 text-center">
        <div v-if="searchLoading" class="space-y-3" role="status">
          <LoaderCircle class="mx-auto h-6 w-6 animate-spin text-zinc-400" aria-hidden="true" />
          <p class="text-sm text-zinc-500">搜索中…</p>
        </div>
        <div v-else-if="searchError" class="max-w-sm space-y-3" role="alert">
          <CircleAlert class="mx-auto h-6 w-6 text-red-500" aria-hidden="true" />
          <p class="text-sm font-medium">搜索暂时不可用</p>
          <p class="text-xs leading-5 text-zinc-500">{{ searchError }}</p>
          <button type="button" class="inline-flex h-9 items-center justify-center rounded-md border border-zinc-200 px-3 text-sm font-medium shadow-sm hover:bg-zinc-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400" @click="submitSearch">重新搜索</button>
        </div>
        <div v-else-if="searchPending" class="space-y-3" role="status">
          <Search class="mx-auto h-6 w-6 text-zinc-400" aria-hidden="true" />
          <p class="text-sm text-zinc-500">输入完成后自动搜索</p>
        </div>
        <div v-else-if="searchQuery.trim()" class="space-y-3">
          <Search class="mx-auto h-6 w-6 text-zinc-400" aria-hidden="true" />
          <p class="text-sm font-medium">未找到结果</p>
          <p class="text-xs text-zinc-500">试试其他关键词</p>
          <button v-if="activeTab === searchEnums.course" type="button" :disabled="checkingLogin || loadingCourseForm" class="inline-flex h-9 items-center justify-center gap-2 rounded-md border border-zinc-200 px-3 text-sm font-medium shadow-sm hover:bg-zinc-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:cursor-not-allowed disabled:opacity-50" @click="handleAddCourse">
            <LoaderCircle v-if="checkingLogin || loadingCourseForm" class="h-4 w-4 animate-spin" aria-hidden="true" /><Plus v-else class="h-4 w-4" aria-hidden="true" />添加新课程
          </button>
        </div>
        <div v-else class="space-y-3">
          <span class="mx-auto flex h-11 w-11 items-center justify-center rounded-xl border border-zinc-200 bg-zinc-50"><Search class="h-5 w-5 text-zinc-400" aria-hidden="true" /></span>
          <p class="text-sm font-medium">输入关键词开始搜索</p>
          <p class="text-xs text-zinc-500">查找课程、评价、教师和学习资源</p>
        </div>
      </div>
    </div>
    <footer class="flex shrink-0 items-center justify-between gap-3 border-t border-zinc-100 px-4 py-3 text-xs text-zinc-500 sm:px-5">
      <span aria-live="polite">{{ !searchLoading && searchResults ? `共 ${searchResults.totalCount} 条结果` : '输入关键词自动搜索' }}</span>
      <span class="hidden items-center gap-3 sm:inline-flex">
        <span class="inline-flex items-center gap-1.5"><kbd class="rounded border border-zinc-200 bg-zinc-50 px-1.5 py-0.5 text-[10px]">Enter</kbd>搜索</span>
        <span class="inline-flex items-center gap-1.5"><kbd class="rounded border border-zinc-200 bg-zinc-50 px-1.5 py-0.5 text-[10px]">Esc</kbd>关闭</span>
      </span>
    </footer>
  </div>
  <component v-if="courseForm" :is="courseForm" v-model="showAddCourseModal" />
</template>

<script lang="ts">
// Retain only navigation context in this tab. AbortSignal changes on every
// account transition. Fetch results afresh when returning to the source page.
type SavedSearch = SearchContext & { page: number; key: string | number; offset: number }
const previousSearch = new WeakMap<AbortSignal, { router: Router; pages: Map<string, SavedSearch> }>()
const maxSources = 8
</script>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, useId, watch } from 'vue'
import { useRoute, useRouter, type Router } from 'vue-router'
import { CircleAlert, LoaderCircle, Search, Plus, X } from 'lucide-vue-next'
import { requestIdentity } from '@/lib/requestIdentity'
import { RequestSignals } from '@/lib/requestSignal'
import { useCreationLogin } from '@/lib/useCreationLogin'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { searchEnums, searchTabs, type SearchType, searchTypeTooltip } from './enums'
import { fetchSearchPage, mergePage, type SearchContext, type SearchResults } from './searchPage'
import type { CourseSearchResult, ReviewSearchResult, TeacherSearchResult, ResourceSearchResult } from '@/types/api/search/search'
import SearchResultCourse from './results/SearchResultCourse.vue'
import SearchResultReview from './results/SearchResultReview.vue'
import SearchResultTeacher from './results/SearchResultTeacher.vue'
import SearchResultResource from './results/SearchResultResource.vue'
import type AddCourseModal from '../courseReview/course/AddCourseModal.vue'

const emit = defineEmits<{ (event: 'close'): void; (event: 'update:creating', value: boolean): void }>()
const searchId = `global-search-${useId()}`
const searchQuery = ref('')
const searchInput = ref<HTMLInputElement | null>(null)
const route = useRoute()
const router = useRouter()
const resourceContextPath = computed(() => {
  if (route.name !== 'disk') return '/'
  const parts = route.params.path
  return '/' + (Array.isArray(parts) ? parts.join('/') : parts || '')
})
const activeTab = ref<SearchType>(route.name === 'disk' ? searchEnums.resource : searchEnums.course)
const resourceKinds = [{ value: 'file', label: '文件' }, { value: 'directory', label: '文件夹' }] as const
const resourceKind = ref<'file' | 'directory'>('file')
const searchResults = shallowRef<SearchResults | null>(null)
const searchLoading = ref(false)
const searchPending = ref(false)
const scrollLoading = ref(false)
const searchError = ref('')
const courseForm = shallowRef<typeof AddCourseModal>()
const loadingCourseForm = ref(false)
const showAddCourseModal = ref(false)
const { checkingLogin, requireLogin } = useCreationLogin()
const toast = useShadcnToast()
type Paging = 'previous' | 'next'
const paging = ref<Paging>()
const scrollContainer = ref<HTMLElement | null>(null)
let searchRequestId = 0
let searchController: AbortController | undefined
let restoredScrollTop: number | undefined
let searchDebounceTimer: ReturnType<typeof setTimeout> | undefined
let active = true
let closed = false

const handleAddCourse = async () => {
  if (checkingLogin.value || loadingCourseForm.value || showAddCourseModal.value || closed) return
  const requestId = searchRequestId
  const isCurrent = () => active && !closed && requestId === searchRequestId
  if (!(await requireLogin('添加课程')) || !isCurrent()) return
  // Keep search usable until the form is ready, then retain its draft across reopens.
  if (!courseForm.value) {
    loadingCourseForm.value = true
    try {
      const form = await import('../courseReview/course/AddCourseModal.vue')
      if (!isCurrent()) return
      courseForm.value = form.default
    } catch {
      if (isCurrent()) toast.error('课程表单加载失败，请重试')
      return
    } finally {
      loadingCourseForm.value = false
    }
  }
  showAddCourseModal.value = true
}
watch(showAddCourseModal, value => emit('update:creating', value))

const cancelScheduledSearch = () => {
  if (searchDebounceTimer !== undefined) {
    clearTimeout(searchDebounceTimer)
    searchDebounceTimer = undefined
  }
}
const focusResult = (event: KeyboardEvent, step: number) => {
  if (event.isComposing || !scrollContainer.value) return
  const fromInput = event.target === searchInput.value
  const controls = [...scrollContainer.value.querySelectorAll<HTMLElement>(fromInput ? 'a' : 'a, button')]
  if (!controls.length) return
  event.preventDefault()
  const index = controls.indexOf(event.target as HTMLElement)
  const next = fromInput && step < 0 ? controls.length - 1 : index + step
  if (next < 0) searchInput.value?.focus()
  else controls[Math.min(next, controls.length - 1)].focus()
}
const identity = requestIdentity().signal
const source = route.fullPath
const previous = previousSearch.get(identity)
const pages = previous?.router === router ? previous.pages : new Map<string, SavedSearch>()
const rowOffset = (panel: HTMLElement, row: HTMLElement) =>
  row.getBoundingClientRect().top - panel.getBoundingClientRect().top
const openResult = (index: number) => {
  const row = searchResults.value?.rows[index]
  const panel = scrollContainer.value
  const element = panel?.querySelectorAll('article')[index]
  if (row && panel && element) {
    pages.delete(source)
    pages.set(source, {
      keyword: searchQuery.value, tab: activeTab.value, kind: resourceKind.value,
      page: row.page, key: row.key, offset: rowOffset(panel, element),
    })
    const oldest = pages.keys().next().value
    if (pages.size > maxSources && oldest !== undefined) pages.delete(oldest)
    previousSearch.set(identity, { router, pages })
  }
  closeSearch()
}
const cancelSearch = () => {
  searchRequestId++
  searchController?.abort()
  searchController = undefined
  cancelScheduledSearch()
  searchPending.value = false
  searchLoading.value = false
  scrollLoading.value = false
  restoredScrollTop = undefined
}
const closeSearch = () => {
  if (closed || showAddCourseModal.value || checkingLogin.value) return
  closed = true
  cancelSearch()
  emit('close')
}
watch(() => route.fullPath, closeSearch)

const alignRow = (panel: HTMLElement, element: HTMLElement, offset: number) => {
  panel.scrollTop += rowOffset(panel, element) - offset
  restoredScrollTop = panel.scrollTop
}

const handleSearch = async ({ direction, saved, event }: { direction?: Paging; saved?: SavedSearch; event?: MouseEvent } = {}) => {
  if (!active || closed || identity.aborted || showAddCourseModal.value) return
  const current = searchResults.value
  let page = saved?.page ?? 1
  if (direction) {
    if (!current || searchLoading.value || scrollLoading.value || searchPending.value) return
    page = direction === 'previous' ? current.firstPage - 1 : current.lastPage + 1
    if (page < 1 || page > current.totalPages) return
  }
  const keyword = searchQuery.value.trim()
  cancelSearch()
  searchError.value = ''
  if (!keyword) {
    searchResults.value = null
    return
  }
  paging.value = direction
  if (!direction) {
    searchLoading.value = true
    searchResults.value = null
  } else {
    scrollLoading.value = true
  }
  const requestId = searchRequestId
  const keyboardTrigger = event?.detail === 0 && event.currentTarget === document.activeElement ? event.currentTarget : null
  const signals = new RequestSignals()
  const isCurrent = () => !identity.aborted && requestId === searchRequestId
  try {
    searchController = new AbortController()
    const signal = signals.combine(searchController.signal, identity)
    const content = await fetchSearchPage(
      { keyword, tab: activeTab.value, kind: resourceKind.value }, resourceContextPath.value, page, signal,
    )
    if (!isCurrent()) return
    const panel = scrollContainer.value
    const first = direction === 'previous' ? panel?.querySelector('article') : null
    const offset = panel && first ? rowOffset(panel, first) : 0
    const results = direction && current ? mergePage(current, content, page) : content
    const keepFocus = keyboardTrigger && keyboardTrigger === document.activeElement
    searchResults.value = results
    searchLoading.value = false
    await nextTick()
    if (!isCurrent()) return
    if (keepFocus && (document.activeElement === keyboardTrigger || document.activeElement === document.body)) {
      const index = direction === 'previous' ? content.rows.length - 1 : results.rows.length - content.rows.length
      panel?.querySelectorAll<HTMLAnchorElement>('article a')[index]?.focus()
      restoredScrollTop = panel?.scrollTop
    } else if (saved && scrollContainer.value) {
      const index = content.rows.findIndex(row => row.key === saved.key)
      const anchor = scrollContainer.value.querySelectorAll('article')[index]
      if (anchor) alignRow(scrollContainer.value, anchor, saved.offset)
    } else if (first && panel?.contains(first)) {
      alignRow(panel, first, offset)
    }
  } catch (error) {
    if (isCurrent()) searchError.value = error instanceof Error ? error.message : '搜索失败，请重试。'
  } finally {
    signals.dispose()
    if (requestId === searchRequestId) {
      searchController = undefined
      searchLoading.value = false
      scrollLoading.value = false
    }
  }
}
const scheduleSearch = (event: Event) => {
  if ((event as InputEvent).isComposing || (event.target as HTMLInputElement & { composing?: boolean }).composing) return
  pages.delete(source)
  cancelSearch()
  searchResults.value = null
  searchError.value = ''
  if (!searchQuery.value.trim()) return
  searchPending.value = true
  searchDebounceTimer = setTimeout(() => {
    searchDebounceTimer = undefined
    void handleSearch()
  }, 280)
}
const handleSearchKeydown = (event: KeyboardEvent) => {
  if (event.isComposing) return
  event.preventDefault()
  submitSearch()
}
const submitSearch = () => {
  void handleSearch()
}
const handleTabClick = (tab: SearchType) => {
  if (activeTab.value === tab || showAddCourseModal.value || checkingLogin.value) return
  pages.delete(source)
  activeTab.value = tab
  void handleSearch()
}
const handleTabKeydown = (event: KeyboardEvent, tab: SearchType) => {
  const index = searchTabs.indexOf(tab)
  let next: number
  if (event.key === 'ArrowRight') next = (index + 1) % searchTabs.length
  else if (event.key === 'ArrowLeft') next = (index - 1 + searchTabs.length) % searchTabs.length
  else if (event.key === 'Home') next = 0
  else if (event.key === 'End') next = searchTabs.length - 1
  else return
  event.preventDefault()
  handleTabClick(searchTabs[next])
  const tablist = (event.currentTarget as HTMLElement).parentElement
  void nextTick(() => tablist?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus())
}
const handleResourceKindClick = (kind: 'file' | 'directory') => {
  if (resourceKind.value === kind) return
  pages.delete(source)
  resourceKind.value = kind
  void handleSearch()
}
const handleScroll = () => {
  if (!scrollContainer.value || !searchResults.value || searchError.value) return
  if (document.activeElement instanceof HTMLButtonElement && scrollContainer.value.contains(document.activeElement)) return
  const { scrollTop, scrollHeight, clientHeight } = scrollContainer.value
  // A programmatic jump to a saved row must not spend another search request.
  if (scrollTop === restoredScrollTop) return
  restoredScrollTop = undefined
  if (scrollTop + clientHeight >= scrollHeight - 20 && searchResults.value.lastPage < searchResults.value.totalPages) {
    void handleSearch({ direction: 'next' })
  }
}
onMounted(() => {
  void nextTick(() => searchInput.value?.focus())
  const saved = pages.get(source)
  if (!saved) return
  searchQuery.value = saved.keyword
  activeTab.value = saved.tab
  resourceKind.value = saved.kind
  void handleSearch({ saved })
})
onUnmounted(() => {
  active = false
  cancelSearch()
})
</script>

<style scoped>
input[type='search']::-webkit-search-cancel-button {
  appearance: none;
}
</style>
