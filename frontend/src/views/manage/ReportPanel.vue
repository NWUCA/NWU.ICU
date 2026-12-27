<template>
  <section v-if="active" class="space-y-4">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div><h2 class="text-lg font-semibold tracking-tight">举报处理</h2><p class="mt-1 text-sm text-zinc-500">查看举报内容并记录处理说明。</p></div>
      <div class="grid w-full grid-cols-2 gap-2 sm:flex sm:w-auto">
        <div class="min-w-0 sm:w-32"><ShadcnSelect :value="reportStatus" :options="reportStatusOptions" aria-label="举报状态" @update:value="updateReportStatus" /></div>
        <div class="min-w-0 sm:w-36"><ShadcnSelect :value="reportBoard" :options="reportBoardOptions" aria-label="举报来源" @update:value="updateReportBoard" /></div>
      </div>
    </div>
    <LoadingSkeleton v-if="sectionLoading && !reports.length" label="正在加载举报" />
    <article v-for="report in reports" v-else :key="report.id" :inert="sectionLoading" :aria-busy="sectionLoading" class="surface-card p-5">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div><span class="rounded bg-red-100 px-2 py-1 text-xs font-medium text-red-700">{{ reasonLabel(report.reason) }}</span><span class="ml-2 text-sm text-zinc-600">#{{ report.id }} · {{ report.entry.board === 'guestbook' ? '留言板' : '公告回复' }}</span></div>
        <time class="text-xs text-zinc-500">{{ formatDate(report.created_at) }}</time>
      </div>
      <p class="mt-4 whitespace-pre-wrap rounded-lg border border-zinc-200 bg-zinc-50 p-4 text-sm leading-6 text-zinc-800">{{ report.entry.content }}</p>
      <p v-if="report.entry.parent_content" class="mt-2 text-xs text-zinc-500">回复上下文：{{ report.entry.parent_content }}</p>
      <dl class="mt-4 grid gap-2 text-sm text-zinc-600 sm:grid-cols-2">
        <div>作者：{{ report.entry.author.nickname }}（{{ report.entry.author.username }}）</div>
        <div>举报人：{{ report.reporter.nickname }}（{{ report.reporter.username }}）</div>
        <div v-if="report.detail" class="sm:col-span-2">说明：{{ report.detail }}</div>
      </dl>
      <div v-if="report.status === 'pending'" class="mt-4 flex flex-col gap-3 sm:flex-row">
        <input v-model.trim="reportNotes[report.id]" :aria-label="`举报 ${report.id} 的处理说明`" maxlength="500" class="min-w-0 flex-1 min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" placeholder="处理说明（必填）" />
        <button class="btn-secondary" @click="resolveReport(report.id, 'dismiss')">驳回举报</button>
        <button class="btn-danger" @click="resolveReport(report.id, 'remove')">移除内容</button>
      </div>
      <p v-else class="mt-4 text-sm text-zinc-600">处理说明：{{ report.handling_note }}</p>
    </article>
    <p v-if="!sectionLoading && !sectionError && !reports.length" class="py-16 text-center text-zinc-500">没有符合条件的举报。</p>
    <div v-if="reportMaxPage > 1" class="flex justify-center pt-2"><ReviewPagination :page="reportPage" :page-count="reportMaxPage" @update:page="loadReports" /></div>
  </section>
  <SectionError v-if="active" :state="section" @retry="loadReports(requestedPage)" />
</template>

<script setup lang="ts">
import { reactive, ref, watch } from 'vue'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import type { ManagementReport } from '@/types/api/management'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import { errorMessage, useSectionLoader } from './useSectionLoader'
import SectionError from './SectionError.vue'

const { active, loadSession, refreshPending } = defineProps<{
  active: boolean
  loadSession: () => Promise<void>
  refreshPending: () => Promise<void>
}>()
const message = useShadcnToast()
const dialog = useShadcnDialog()
const section = useSectionLoader(loadSession)
const { loading: sectionLoading, error: sectionError } = section
const reasonLabel = (value: ManagementReport['reason']) => ({ spam: '垃圾广告', abuse: '攻击辱骂', privacy: '泄露隐私', other: '其他' })[value]
const formatDate = (value: string) => new Date(value).toLocaleString('zh-CN')

const reports = ref<ManagementReport[]>([])
const reportStatus = ref<'pending' | 'dismissed' | 'removed'>('pending')
const reportBoard = ref<'' | 'guestbook' | 'announcement'>('')
const reportStatusOptions = [{ value: 'pending', label: '待处理' }, { value: 'dismissed', label: '已驳回' }, { value: 'removed', label: '已移除' }]
const reportBoardOptions = [{ value: '', label: '全部来源' }, { value: 'guestbook', label: '留言板' }, { value: 'announcement', label: '公告回复' }]
const updateReportStatus = (value: string | number | null) => {
  if (value !== 'pending' && value !== 'dismissed' && value !== 'removed') return
  reportStatus.value = value
  void loadReports(1)
}
const updateReportBoard = (value: string | number | null) => {
  if (value !== '' && value !== 'guestbook' && value !== 'announcement') return
  reportBoard.value = value
  void loadReports(1)
}
const reportPage = ref(1)
const reportMaxPage = ref(1)
const reportNotes = reactive<Record<number, string>>({})
let reportKey = ''
let requestedPage = 1

const loadReports = async (page = 1) => {
  requestedPage = page
  const key = JSON.stringify([page, reportStatus.value, reportBoard.value])
  if (key !== reportKey) reports.value = []
  reportKey = key
  return section.load('举报加载失败。',
    signal => api.get({
      url: '/api/management/reports/', options: { signal },
      query: { status: reportStatus.value, board: reportBoard.value || undefined, page, pageSize: 10 },
    }),
    data => {
      reports.value = data.results
      requestedPage = data.page
      reportPage.value = data.page
      reportMaxPage.value = data.max_page
      return true
    })
}

const resolveReport = async (id: number, decision: 'dismiss' | 'remove') => {
  const note = reportNotes[id]?.trim()
  if (!note) { sectionError.value = '请先填写处理说明。'; return }
  const isVisible = () => active && reports.value.some(report => report.id === id)
  if (decision === 'remove' && !(await dialog.confirm({ title: '移除举报内容', description: '确定移除该内容并处理它的全部待处理举报吗？', confirmText: '移除内容', destructive: true }))) return
  if (!isVisible()) return
  try {
    const response = await api.post({ url: '/api/management/reports/:id/resolve/', params: { id }, query: { decision, note } })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200 && response.status !== 409) {
      if (isVisible()) sectionError.value = errorMessage(response.errors, '处理举报失败。')
      return
    }
    const pending = refreshPending()
    // A decision can affect other pages and filters. Supersede any read
    // started before the decision, keeping the latest requested page.
    if (active) {
      const showConflict = response.status === 409 && isVisible()
      const refreshed = await loadReports(requestedPage)
      if (showConflict && refreshed && active) {
        message.info('该举报已被处理，列表已刷新。')
      }
    }
    await pending
  } catch {
    if (isVisible()) sectionError.value = '无法确认处理结果，请刷新列表后再试。'
  }
}

watch(() => active, visible => {
  if (visible) void loadReports()
  else section.reset()
}, { immediate: true })
</script>
