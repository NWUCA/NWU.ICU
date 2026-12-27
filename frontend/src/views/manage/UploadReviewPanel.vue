<template>
  <section v-if="active" class="space-y-4">
    <div class="flex flex-wrap items-center justify-between gap-3"><h2 class="text-lg font-semibold tracking-tight">投稿审核</h2><div class="w-36"><ShadcnSelect :value="uploadStatus" :options="uploadStatusOptions" aria-label="审核状态" @update:value="updateUploadStatus" /></div></div>
    <LoadingSkeleton v-if="sectionLoading && !uploads.length" label="正在加载投稿" />
    <article v-for="upload in uploads" v-else :key="`${upload.id}-${upload.revision}-${upload.status}`" :inert="sectionLoading || upload.saving" :aria-busy="sectionLoading || upload.saving" class="surface-card p-5">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div><h2 class="font-semibold">投稿 #{{ upload.id }}</h2><p class="mt-1 text-sm text-zinc-600"><template v-if="upload.uploaded_by">{{ upload.uploaded_by.nickname }}（{{ upload.uploaded_by.username }}）</template><template v-else>匿名投稿</template> · {{ upload.total_size_display }}</p></div>
        <span class="rounded bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-700">{{ uploadStatusLabel(upload.status) }}</span>
      </div>
      <div class="mt-4 space-y-2 rounded-lg border border-zinc-200 bg-zinc-50 p-4 text-sm">
        <template v-for="file in upload.files" :key="file.id">
          <span v-if="upload.status === 'approved' || upload.files_deleted_at" class="block">{{ file.relative_path }} · {{ file.size_display }}</span>
          <a v-else :href="`/api/management/uploads/files/${file.id}/download/`" class="text-link block">{{ file.relative_path }} · {{ file.size_display }}</a>
        </template>
      </div>
      <div v-if="upload.status === 'approved' && toSafeExternalUrl(upload.resource_url)" class="mt-4">
        <p class="text-xs font-medium text-zinc-500">主站目录</p>
        <a
          :href="toSafeExternalUrl(upload.resource_url) ?? undefined"
          target="_blank"
          rel="noopener noreferrer"
          class="text-link mt-1 block break-all text-sm"
        >{{ displayResourceUrl(upload.resource_url) }}</a>
      </div>
      <p v-if="upload.status === 'rejected' && upload.rejection_reason" class="mt-4 whitespace-pre-wrap break-words text-sm text-red-700">拒绝理由：{{ upload.rejection_reason }}</p>
      <div v-if="upload.status === 'pending' || upload.status === 'publish_failed'" class="mt-4 grid gap-3">
        <label class="text-sm font-medium text-zinc-700">最终目录<input v-model.trim="upload.destination" maxlength="2048" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
        <label class="text-sm font-medium text-zinc-700">拒绝理由<input v-model.trim="upload.reason" maxlength="2000" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
        <div class="flex justify-end gap-3">
          <button class="inline-flex min-h-10 items-center justify-center rounded-md border border-red-200 bg-white px-4 py-2 text-sm font-medium text-red-700 shadow-sm transition-colors hover:bg-red-50" @click="reviewUpload(upload, 'reject')">拒绝</button>
          <button class="btn-primary" @click="reviewUpload(upload, upload.status === 'publish_failed' ? 'retry' : 'approve')">{{ upload.status === 'publish_failed' ? '重新发布' : '通过并发布' }}</button>
        </div>
      </div>
      <p v-if="upload.publish_error" class="mt-3 text-sm text-red-700">发布错误：{{ upload.publish_error }}</p>
    </article>
    <p v-if="!sectionLoading && !sectionError && !uploads.length" class="py-16 text-center text-zinc-500">没有符合条件的投稿。</p>
    <div v-if="uploadMaxPage > 1" class="flex justify-center pt-2"><ReviewPagination :page="uploadPage" :page-count="uploadMaxPage" @update:page="loadUploads" /></div>
  </section>
  <SectionError v-if="active" :state="section" @retry="loadUploads(uploadRetryPage)" />
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useShadcnToast } from '@/lib/useShadcnToast'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import { toSafeExternalUrl } from '@/lib/security'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'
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
const section = useSectionLoader(loadSession)
const { loading: sectionLoading, error: sectionError } = section
const uploadStatusLabel = (value: ResourceUploadRequest['status']) => ({ pending: '待审核', publishing: '发布中', approved: '已通过', rejected: '已拒绝', publish_failed: '发布失败' })[value]

const displayResourceUrl = (rawUrl: unknown) => {
  const safeUrl = toSafeExternalUrl(rawUrl)
  if (!safeUrl) return ''
  try {
    return decodeURIComponent(safeUrl)
  } catch {
    return safeUrl
  }
}

type UploadRow = ResourceUploadRequest & { destination: string; reason: string; saving: boolean }
const uploads = ref<UploadRow[]>([])
const uploadStatus = ref<ResourceUploadRequest['status'] | ''>('pending')
const uploadStatusOptions = [{ value: 'pending', label: '待审核' }, { value: 'publish_failed', label: '发布失败' }, { value: 'publishing', label: '发布中' }, { value: 'rejected', label: '已拒绝' }, { value: 'approved', label: '已通过' }, { value: '', label: '全部状态' }]
const updateUploadStatus = (value: string | number | null) => {
  if (value !== '' && value !== 'pending' && value !== 'publish_failed' && value !== 'publishing' && value !== 'rejected' && value !== 'approved') return
  uploadStatus.value = value
  void loadUploads(1)
}
const uploadPage = ref(1)
const uploadMaxPage = ref(1)
let uploadKey = ''
let uploadRetryPage = 1

const loadUploads = async (page = 1) => {
  uploadRetryPage = page
  const key = JSON.stringify([page, uploadStatus.value])
  if (key !== uploadKey) uploads.value = []
  uploadKey = key
  return section.load('投稿加载失败。',
    signal => api.get({
      url: '/api/management/uploads/', options: { signal },
      query: { status: uploadStatus.value || undefined, page, pageSize: 10 },
    }),
    data => {
      uploads.value = data.results.map(upload => {
        const current = uploads.value.find(row => row.id === upload.id && row.revision === upload.revision && row.status === upload.status)
        return current ? Object.assign(current, upload) : { ...upload, destination: upload.target_path, reason: '', saving: false }
      })
      uploadPage.value = data.page
      uploadMaxPage.value = data.max_page
    })
}

const reviewUpload = async (upload: UploadRow, action: 'approve' | 'reject' | 'retry') => {
  if (upload.saving) return
  if (action === 'reject' && !upload.reason.trim()) { sectionError.value = '拒绝投稿时必须填写理由。'; return }
  const isVisible = () => active && uploads.value.includes(upload)
  upload.saving = true
  try {
    const response = await api.post({
      url: '/api/management/uploads/:id/', params: { id: upload.id },
      query: { action, expected_revision: upload.revision, target_path: upload.destination, reason: action === 'reject' ? upload.reason : undefined },
    })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) {
      if (isVisible()) sectionError.value = errorMessage(response.errors, '审核投稿失败。')
      return
    }
    if (action === 'approve') message.success('审核已通过，资料正在发布。')
    if (isVisible()) {
      uploads.value = uploads.value.filter(row => row !== upload)
      await Promise.allSettled([loadUploads(uploadPage.value), refreshPending()])
    } else {
      await refreshPending()
    }
  } catch {
    if (isVisible()) sectionError.value = '无法确认审核结果，请刷新列表后再试。'
  } finally {
    upload.saving = false
  }
}

watch(() => active, visible => {
  if (visible) void loadUploads()
  else section.reset()
}, { immediate: true })
</script>
