<template>
  <section v-if="active" class="space-y-4">
    <div class="surface-card p-5">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 class="font-semibold">{{ editingAnnouncementId === null ? '发布公告' : '编辑公告' }}</h2>
          <p class="mt-1 text-sm text-zinc-500">优先级越高越靠前；相同优先级按更新时间倒序。</p>
        </div>
        <button v-if="editingAnnouncementId !== null" type="button" :disabled="announcementLocked" class="btn-secondary" @click="cancelAnnouncementEdit">取消编辑</button>
      </div>
      <div class="mt-5 grid gap-4 sm:grid-cols-[minmax(0,1fr)_10rem]">
        <label class="block text-sm font-medium text-zinc-700">标题
          <input v-model.trim="announcementTitle" :disabled="announcementLocked" maxlength="100" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:bg-zinc-100" />
        </label>
        <label class="block text-sm font-medium text-zinc-700">优先级
          <input v-model.number="announcementPriority" :disabled="announcementLocked" type="number" min="-100" max="100" step="1" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:bg-zinc-100" />
        </label>
      </div>
      <label class="mt-5 block text-sm font-medium text-zinc-700">正文</label>
      <div class="mt-2"><GuestbookEditor v-model="announcementContent" appearance="shadcn" :disabled="announcementLocked" allow-images placeholder="输入公告内容…" /></div>
      <section v-if="announcementConflict" aria-label="公告版本对照" class="mt-4 space-y-3 rounded-lg border border-amber-200 bg-amber-50 p-4 text-sm text-amber-950">
        <p role="alert">公告已被其他管理员修改。已保留你的草稿，请核对最新版后再保存。</p>
        <template v-if="latestAnnouncement">
          <div class="max-h-72 space-y-2 overflow-y-auto rounded-md border border-amber-200 bg-white p-3 text-zinc-800 [overflow-wrap:anywhere]">
            <h3 class="font-medium">最新版（只读） · {{ latestAnnouncement.title }}</h3>
            <p class="text-xs text-zinc-600">{{ latestAnnouncement.is_visible ? '已发布' : '已隐藏' }} · 优先级 {{ latestAnnouncement.priority }} · 更新于 {{ formatDate(latestAnnouncement.updated_at) }}</p>
            <div class="prose prose-sm max-w-none" v-html="sanitizeAnnouncementHtml(latestAnnouncement.content)" />
          </div>
          <p v-if="overlappingFields.length">双方都修改了{{ overlappingFields.join('、') }}。合并后，这些字段会保留你的版本。</p>
          <p>合并会保留你改过的字段，其他字段采用最新版。核对后仍需点击「保存修改」。</p>
          <div class="flex flex-wrap gap-2">
            <button type="button" class="btn-secondary" :disabled="announcementLocked" @click="mergeAnnouncement">合并到草稿</button>
            <button type="button" class="btn-secondary" :disabled="announcementLocked" @click="reloadAnnouncement">载入最新版</button>
          </div>
        </template>
        <p v-else-if="announcementConflict.error">{{ announcementConflict.error }} <button type="button" :disabled="announcementLocked" class="underline" @click="checkAnnouncementConflict()">重新核对</button></p>
        <p v-else role="status">正在读取最新版…</p>
      </section>
      <div class="mt-5 flex flex-wrap items-center justify-end gap-3">
        <p v-if="announcementMessage" :role="announcementSucceeded ? 'status' : 'alert'" class="mr-auto flex w-full items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="announcementSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="announcementSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ announcementMessage }}</p>
        <button :disabled="announcementLocked || !!announcementConflict" class="btn-primary px-5" @click="saveAnnouncement">
          {{ announcementBusy ? '正在保存…' : editingAnnouncementId === null ? '发布公告' : '保存修改' }}
        </button>
      </div>
    </div>

    <div class="surface-card p-5">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h2 class="font-semibold">公告列表</h2>
        <div class="w-32"><ShadcnSelect :value="announcementVisibility" :options="announcementVisibilityOptions" aria-label="公告状态" :disabled="announcementLocked" @update:value="updateAnnouncementVisibility" /></div>
      </div>
      <LoadingSkeleton v-if="sectionLoading && !announcements.length" class="mt-4" label="正在加载公告" />
      <div v-else-if="announcements.length" class="mt-4 divide-y divide-zinc-200 rounded-xl border border-zinc-200">
        <article v-for="announcement in announcements" :key="announcement.id" :inert="sectionLoading" :aria-busy="sectionLoading" class="p-4">
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div class="min-w-0">
              <h3 class="truncate font-medium text-zinc-900">{{ announcement.title || '公告' }}</h3>
              <p class="mt-1 text-xs text-zinc-500">优先级 {{ announcement.priority }} · 更新于 {{ formatDate(announcement.updated_at) }}</p>
              <p v-if="protectAnnouncement(announcement)" class="mt-1 text-xs text-amber-800">请先保存或取消编辑，再更改这条公告的状态。</p>
            </div>
            <div class="flex flex-wrap gap-2">
              <button type="button" class="btn-secondary min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="editAnnouncement(announcement)">编辑</button>
              <button type="button" class="btn-secondary min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="changeAnnouncementState(announcement, 'visibility')">{{ announcement.is_visible ? '隐藏' : '发布' }}</button>
              <button v-if="!announcement.is_visible" type="button" class="btn-danger min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="changeAnnouncementState(announcement, 'delete')">删除</button>
            </div>
          </div>
          <div v-if="actionConflictId === announcement.id" class="mt-3 max-h-72 overflow-y-auto rounded-md bg-amber-50 p-3 text-sm [overflow-wrap:anywhere]">
            <p class="mb-2 font-medium text-amber-950">最新版（只读）</p>
            <div class="prose prose-sm max-w-none" v-html="sanitizeAnnouncementHtml(announcement.content)" />
          </div>
        </article>
      </div>
      <p v-else-if="!sectionError" class="py-12 text-center text-zinc-500">没有{{ announcementVisibility === 'published' ? '已发布' : '已隐藏' }}的公告。</p>
      <div v-if="announcementMaxPage > 1" class="mt-5 flex justify-center"><ReviewPagination :page="announcementPage" :page-count="announcementMaxPage" @update:page="loadAnnouncements" /></div>
    </div>
  </section>
  <SectionError v-if="active" :state="section" @retry="loadAnnouncements(announcementRetryPage)" />
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import { CheckCircle2, CircleAlert } from 'lucide-vue-next'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import GuestbookEditor from '@/components/guestbook/GuestbookEditor.vue'
import { sanitizeAnnouncementHtml } from '@/lib/guestbook'
import type { GuestbookEntry } from '@/types/api/guestbook'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import { errorMessage, useSectionLoader } from './useSectionLoader'
import SectionError from './SectionError.vue'

const { active, loadSession } = defineProps<{
  active: boolean
  loadSession: () => Promise<void>
}>()
const dialog = useShadcnDialog()
const section = useSectionLoader(loadSession)
const { loading: sectionLoading, error: sectionError } = section
const formatDate = (value: string) => new Date(value).toLocaleString('zh-CN')

const announcementTitle = ref('')
const announcementContent = ref('')
const announcementPriority = ref(0)
const originalAnnouncement = ref<GuestbookEntry>()
const editingAnnouncementId = computed(() => originalAnnouncement.value?.id ?? null)
const announcementConflict = ref<{ latest?: GuestbookEntry; error?: string }>()
const latestAnnouncement = computed(() => announcementConflict.value?.latest)
const announcementBusy = ref(false)
const announcementMessage = ref('')
const announcementSucceeded = ref(false)
const announcements = ref<GuestbookEntry[]>([])
const announcementVisibility = ref<'published' | 'hidden'>('published')
const announcementVisibilityOptions = [{ value: 'published', label: '已发布' }, { value: 'hidden', label: '已隐藏' }]
const updateAnnouncementVisibility = (value: string | number | null) => {
  if (value !== 'published' && value !== 'hidden') return
  announcementVisibility.value = value
  void loadAnnouncements(1)
}
const announcementPage = ref(1)
const announcementMaxPage = ref(1)
const announcementActionId = ref<number | null>(null)
const actionConflictId = ref<number | null>(null)
const announcementLocked = computed(() => announcementBusy.value || announcementActionId.value !== null)
let announcementSubmissionId = crypto.randomUUID()
let announcementKey = ''
let announcementRetryPage = 1

const changedFields = computed(() => {
  const original = originalAnnouncement.value
  const content = announcementContent.value === '<p></p>' ? '' : announcementContent.value
  return {
    title: announcementTitle.value !== (original?.title ?? ''),
    content: content !== (original?.content ?? ''),
    priority: announcementPriority.value !== (original?.priority ?? 0),
  }
})
const announcementDirty = computed(() => Object.values(changedFields.value).some(Boolean))
const protectAnnouncement = (entry: GuestbookEntry) =>
  entry.id === editingAnnouncementId.value && (announcementDirty.value || !!announcementConflict.value)
const overlappingFields = computed(() => {
  const original = originalAnnouncement.value
  const latest = latestAnnouncement.value
  const fields: string[] = []
  if (!original || !latest) return fields
  if (changedFields.value.title && original.title !== latest.title && announcementTitle.value !== latest.title) fields.push('标题')
  if (changedFields.value.content && original.content !== latest.content && announcementContent.value !== latest.content) fields.push('正文')
  if (changedFields.value.priority && original.priority !== latest.priority && announcementPriority.value !== latest.priority) fields.push('优先级')
  return fields
})

watch([announcementTitle, announcementContent, announcementPriority], () => {
  if (announcementSucceeded.value) announcementMessage.value = ''
}, { flush: 'sync' })

const setAnnouncementEditor = (entry?: GuestbookEntry) => {
  originalAnnouncement.value = entry
  actionConflictId.value = null
  announcementConflict.value = undefined
  announcementTitle.value = entry?.title ?? ''
  announcementContent.value = entry?.content ?? ''
  announcementPriority.value = entry?.priority ?? 0
  announcementSucceeded.value = false
  announcementMessage.value = ''
  announcementSubmissionId = crypto.randomUUID()
}

let discardAnnouncement: Promise<boolean> | undefined
const canLeaveAnnouncement = () => {
  if (!announcementDirty.value) return true
  if (announcementLocked.value) return false
  discardAnnouncement ??= dialog.confirm({
    title: '放弃公告草稿？',
    description: '当前未保存的标题、正文和优先级修改将丢失。',
    confirmText: '放弃修改', cancelText: '继续编辑', destructive: true,
  }).finally(() => { discardAnnouncement = undefined })
  return discardAnnouncement
}
onBeforeRouteLeave(canLeaveAnnouncement)
const warnUnsavedAnnouncement = (event: BeforeUnloadEvent) => {
  if (!announcementDirty.value) return
  event.preventDefault()
  event.returnValue = true
}
onMounted(() => window.addEventListener('beforeunload', warnUnsavedAnnouncement))
onUnmounted(() => window.removeEventListener('beforeunload', warnUnsavedAnnouncement))

const editAnnouncement = async (entry: GuestbookEntry) => {
  if (announcementLocked.value || protectAnnouncement(entry)) return
  if (!announcementDirty.value || await canLeaveAnnouncement()) setAnnouncementEditor(entry)
}
const cancelAnnouncementEdit = async () => {
  if (!announcementLocked.value && await canLeaveAnnouncement()) setAnnouncementEditor()
}
const reloadAnnouncement = async () => {
  const latest = latestAnnouncement.value
  if (latest && !announcementLocked.value && await canLeaveAnnouncement()) setAnnouncementEditor(latest)
}
const mergeAnnouncement = () => {
  const latest = latestAnnouncement.value
  if (!latest || announcementLocked.value) return
  const changes = changedFields.value
  if (!changes.title) announcementTitle.value = latest.title ?? ''
  if (!changes.content) announcementContent.value = latest.content
  if (!changes.priority) announcementPriority.value = latest.priority
  originalAnnouncement.value = latest
  announcementConflict.value = undefined
  announcementMessage.value = ''
}

const loadAnnouncements = async (page = 1) => {
  announcementRetryPage = page
  const key = JSON.stringify([page, announcementVisibility.value])
  if (key !== announcementKey) announcements.value = []
  announcementKey = key
  const visibility = announcementVisibility.value
  return section.load('公告加载失败。',
    signal => api.get({
      url: '/api/management/announcements/', options: { signal },
      query: { visibility, page, pageSize: 10 },
    }),
    data => {
      announcements.value = data.results
      announcementPage.value = data.page
      announcementMaxPage.value = data.max_page
      return data.results
    })
}

const checkAnnouncementConflict = async (refreshList = false) => {
  const original = originalAnnouncement.value
  if (!original) return
  announcementConflict.value = {}
  const conflict = announcementConflict.value
  const isNewVersion = (entry: GuestbookEntry) => entry.id === original.id && entry.updated_at !== original.updated_at
  try {
    const page = refreshList && active ? await loadAnnouncements(announcementPage.value) : undefined
    const latest = page?.find(isNewVersion)
    if (latest) { conflict.latest = latest; return }
    // A priority or visibility change can move this entry off the current page.
    const response = await api.get({ url: '/api/management/announcements/', query: { id: original.id } })
    if (response.status === 403) await loadSession()
    if (response.status !== 200) throw new Error()
    conflict.latest = response.content.results.find(isNewVersion)
    if (!conflict.latest) conflict.error = '未找到更新的公告，可能已被删除。'
  } catch {
    conflict.error = '暂时无法读取最新版。'
  }
}

const saveAnnouncement = async () => {
  if (announcementLocked.value || announcementConflict.value) return
  announcementSucceeded.value = false
  const operation = {
    original: originalAnnouncement.value,
    title: announcementTitle.value,
    content: announcementContent.value,
    priority: announcementPriority.value,
    submissionId: announcementSubmissionId,
  }
  if (!operation.title || !operation.content) { announcementMessage.value = '标题和正文不能为空。'; return }
  if (!Number.isInteger(operation.priority) || operation.priority < -100 || operation.priority > 100) {
    announcementSucceeded.value = false
    announcementMessage.value = '优先级必须是 -100 到 100 之间的整数。'
    return
  }
  announcementBusy.value = true; announcementMessage.value = ''
  try {
    const response = !operation.original
      ? await api.post({
          url: '/api/management/announcements/',
          query: { title: operation.title, content: operation.content, priority: operation.priority, submission_id: operation.submissionId },
        })
      : await api.put({
          url: '/api/management/announcements/:id/',
          params: { id: operation.original.id },
          query: { title: operation.title, content: operation.content, priority: operation.priority, expected_updated_at: operation.original.updated_at },
        })
    if (response.status === 403) { await loadSession(); return }
    if (response.status === 409 && operation.original) {
      void checkAnnouncementConflict(true)
      return
    }
    if (response.status !== 200 && response.status !== 201) throw new Error(errorMessage(response.errors, '公告发布失败。'))
    setAnnouncementEditor()
    announcementSucceeded.value = true
    announcementMessage.value = !operation.original
      ? ('created' in response.content && response.content.created ? '公告已发布。' : '该公告已经发布。')
      : '公告已更新。'
    if (active) await loadAnnouncements(announcementPage.value)
  } catch (error) { announcementSucceeded.value = false; announcementMessage.value = error instanceof Error ? error.message : '公告发布失败。' } finally { announcementBusy.value = false }
}

const changeAnnouncementState = async (announcement: GuestbookEntry, action: 'visibility' | 'delete') => {
  if (announcementLocked.value || protectAnnouncement(announcement)) return
  // The list can refresh independently while an older body is still open.
  const original = originalAnnouncement.value
  if (original?.id === announcement.id && original.updated_at !== announcement.updated_at) {
    announcementSucceeded.value = false
    announcementMessage.value = '编辑区与列表中的公告版本不同，请点击「编辑」核对最新版后再操作。'
    return
  }
  if (action === 'delete') {
    if (announcement.is_visible) return
    const confirmed = await dialog.confirm({
      title: '删除公告',
      description: '确定从公告管理中移除这条已隐藏的公告吗？移除后无法在管理界面恢复。',
      confirmText: '删除公告', destructive: true,
    })
    if (!confirmed || announcementLocked.value || protectAnnouncement(announcement)) return
  }
  announcementActionId.value = announcement.id
  actionConflictId.value = null
  announcementMessage.value = ''
  announcementSucceeded.value = false
  const nextPage = announcements.value.length === 1 && announcementPage.value > 1 ? announcementPage.value - 1 : announcementPage.value
  const label = action === 'delete' ? '删除' : announcement.is_visible ? '隐藏' : '发布'
  const params = { id: announcement.id }
  const version = { expected_updated_at: announcement.updated_at }
  try {
    const response = action === 'delete'
      ? await api.delete({ url: '/api/management/announcements/:id/', params, query: version })
      : await api.post({
          url: '/api/management/announcements/:id/visibility/', params,
          query: { visible: !announcement.is_visible, ...version },
        })
    if (response.status === 403) { await loadSession(); return }
    if (response.status === 409 || response.status === 404) {
      // Never repeat a destructive action against an unseen version.
      const page = active ? await loadAnnouncements(announcementPage.value) : undefined
      const latest = page?.find(entry => entry.id === announcement.id)
      if (page && editingAnnouncementId.value === announcement.id && !protectAnnouncement(announcement)) {
        setAnnouncementEditor(latest)
      }
      actionConflictId.value = latest?.id ?? null
      announcementMessage.value = `「${announcement.title}」已更改或移除，本次未${label}。请核对最新版后再操作。`
      return
    }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, `公告${label}失败。`))
    if (editingAnnouncementId.value === announcement.id) setAnnouncementEditor()
    announcementSucceeded.value = true
    announcementMessage.value = `公告已${label}。`
    if (active) await loadAnnouncements(nextPage)
  } catch (error) {
    announcementSucceeded.value = false
    announcementMessage.value = error instanceof Error ? error.message : `公告${label}失败。`
  } finally { announcementActionId.value = null }
}

watch(() => active, visible => {
  if (visible) void loadAnnouncements()
  else section.reset()
}, { immediate: true })
</script>
