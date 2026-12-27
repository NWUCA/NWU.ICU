<template>
  <AppPageLayout title="分享资料" description="上传学习资料，审核通过后会发布到资料站。" appearance="shadcn" width="reading">
    <template #actions>
      <a href="/disk" target="_blank" rel="noopener noreferrer" :class="secondaryButtonClass">
        <ArrowUpRight class="h-4 w-4" aria-hidden="true" />浏览资料
      </a>
    </template>

    <div class="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_19rem]">
      <section class="min-w-0 rounded-xl border border-zinc-200 bg-white shadow-sm" aria-labelledby="upload-files-title">
        <header class="flex items-start justify-between gap-4 px-5 pt-5 sm:px-6 sm:pt-6">
          <div>
            <h2 id="upload-files-title" class="flex items-center gap-2.5 text-base font-semibold tracking-tight">
              <span class="inline-flex h-6 w-6 items-center justify-center rounded-full border border-zinc-200 bg-zinc-50 text-xs text-zinc-600" aria-hidden="true">1</span>
              选择文件
            </h2>
            <p class="mt-2 text-sm leading-6 text-zinc-500">支持文件夹上传，保留原有目录结构。</p>
          </div>
          <span class="shrink-0 rounded-md border border-zinc-200 px-2 py-0.5 text-xs tabular-nums text-zinc-500">{{ selectedFiles.length }} / {{ maxFileCount }}</span>
        </header>

        <div class="p-5 sm:p-6">
          <input ref="fileInput" class="hidden" type="file" multiple :accept="acceptExtensions" :disabled="selectionLocked" @change="handleFileInput" />
          <input ref="folderInput" class="hidden" type="file" multiple webkitdirectory :disabled="selectionLocked" @change="handleFileInput" />
          <div
            class="flex min-h-60 flex-col items-center justify-center rounded-lg border border-dashed px-4 py-8 text-center transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2"
            :class="[isDragging ? 'border-zinc-500 bg-zinc-100' : 'border-zinc-300 bg-zinc-50/50', selectionLocked ? 'cursor-not-allowed opacity-60' : 'cursor-pointer hover:border-zinc-400 hover:bg-zinc-50']"
            role="button" :tabindex="selectionLocked ? -1 : 0" :aria-disabled="selectionLocked" aria-label="选择要投稿的文件"
            @click="chooseFiles()" @keydown.enter.self.prevent="chooseFiles()" @keydown.space.self.prevent="chooseFiles()"
            @dragenter.prevent="isDragging = !selectionLocked" @dragover.prevent="isDragging = !selectionLocked" @dragleave.prevent="handleDragLeave" @drop.prevent="handleDrop"
          >
            <span class="inline-flex h-12 w-12 items-center justify-center rounded-lg border border-zinc-200 bg-white text-zinc-500 shadow-sm"><Upload class="h-5 w-5" aria-hidden="true" /></span>
            <p class="mt-4 text-sm font-medium text-zinc-950">拖放文件或文件夹到这里</p>
            <p class="mt-1.5 text-xs leading-5 text-zinc-500">图片、PDF、Office、文本与常见压缩文件</p>
            <div class="mt-5 flex flex-wrap justify-center gap-2">
              <button type="button" :class="primaryButtonClass" :disabled="selectionLocked" @click.stop="chooseFiles()">选择文件</button>
              <button type="button" :class="secondaryButtonClass" :disabled="selectionLocked" @click.stop="chooseFiles(true)"><Folder class="h-4 w-4" aria-hidden="true" />选择文件夹</button>
            </div>
          </div>
          <p class="mt-3 text-xs leading-5 text-zinc-500">单个文件不超过 {{ formatBytes(maxFileSize) }}，每次最多 {{ maxFileCount }} 个文件。</p>
          <div v-if="scanning" class="mt-3 flex items-center justify-between gap-3 text-sm text-zinc-700">
            <span role="status" class="inline-flex items-center gap-2"><Loader2 class="h-4 w-4 animate-spin" aria-hidden="true" />正在扫描文件…</span>
            <button type="button" :class="secondaryButtonClass" @click="cancelScan">取消扫描</button>
          </div>
          <div v-if="fileError" role="alert" class="mt-4 flex items-start gap-2 rounded-md border border-red-200 bg-red-50/40 p-3 text-sm leading-5 text-red-600">
            <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="min-w-0 break-words">{{ fileError }}</p>
          </div>

          <div v-if="selectedFiles.length" class="mt-6">
            <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
              <h3 class="text-sm font-medium">已选择的文件</h3>
              <button type="button" class="inline-flex h-8 items-center justify-center rounded-md px-2 text-xs text-zinc-500 hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50" :disabled="selectionLocked" @click="clearFiles">清空全部</button>
            </div>
            <UploadSelectionList :files="selectedFiles" :disabled="selectionLocked" @remove="removeFile" />
          </div>
        </div>
      </section>

      <aside class="min-w-0 space-y-4 lg:sticky lg:top-24">
        <section class="rounded-xl border border-zinc-200 bg-white p-5 shadow-sm sm:p-6" aria-labelledby="upload-submit-title" :aria-busy="isSubmitting">
          <h2 id="upload-submit-title" class="flex items-center gap-2.5 text-base font-semibold tracking-tight"><span class="inline-flex h-6 w-6 items-center justify-center rounded-full border border-zinc-200 bg-zinc-50 text-xs text-zinc-600" aria-hidden="true">2</span>提交审核</h2>
          <div class="mt-5">
            <p class="text-xs font-medium text-zinc-500">目标目录</p>
            <div class="mt-2 flex items-start gap-2.5 rounded-md border border-zinc-200 bg-zinc-50/50 px-3 py-3">
              <Folder class="mt-0.5 h-4 w-4 shrink-0 text-zinc-400" aria-hidden="true" />
              <p class="min-w-0 break-all text-sm" :class="targetConfirmed ? 'font-medium text-zinc-950' : 'text-zinc-500'">{{ targetConfirmed ? finalTargetPath : '尚未选择目录' }}</p>
            </div>
            <button type="button" :class="[secondaryButtonClass, 'mt-2 w-full']" :disabled="selectionLocked || !selectedFiles.length" @click="openDirectoryModal">{{ targetConfirmed ? '更改目录' : '选择目录' }}</button>
          </div>
          <dl class="mt-5 space-y-2.5 border-t border-zinc-100 pt-4 text-sm">
            <div class="flex items-baseline justify-between gap-3"><dt class="text-zinc-500">已选文件</dt><dd class="font-medium tabular-nums">{{ selectedFiles.length }} 个</dd></div>
            <div class="flex items-baseline justify-between gap-3"><dt class="text-zinc-500">合计大小</dt><dd class="font-medium tabular-nums">{{ formatBytes(totalSize) }}</dd></div>
          </dl>
          <div v-if="guestLimit" role="alert" class="mt-4 rounded-md border border-amber-200 bg-amber-50 px-3 py-3 text-sm leading-6 text-amber-950">
            <p>{{ guestLimit }}</p>
            <a href="/login?redirect=%2Fupload" target="_blank" rel="noopener noreferrer" class="font-medium underline underline-offset-4" @click="continueAfterLogin = true">注册或登录</a>后可使用个人额度。返回此页可继续提交已选文件。
          </div>
          <div v-else-if="configReady && totalSize > quotaRemaining" role="alert" class="mt-4 rounded-md border border-red-200 bg-red-50/40 px-3 py-2 text-xs leading-5 text-red-600">所选文件超过剩余上传额度，请减少文件后重试。</div>
          <div v-if="submitError" role="alert" class="mt-4 flex items-start gap-2 rounded-md border border-red-200 bg-red-50/40 p-3 text-sm leading-5 text-red-600"><AlertCircle class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="min-w-0 break-words">{{ submitError }}</p></div>
          <button type="button" :class="[primaryButtonClass, 'mt-5 min-h-10 h-auto w-full py-2.5']" :disabled="!canSubmit" @click="submitUpload"><Loader2 v-if="isSubmitting" class="h-4 w-4 shrink-0 animate-spin" aria-hidden="true" /><span class="min-w-0">{{ submitButtonText }}</span></button>
          <div v-if="isSubmitting" class="mt-3 h-1.5 overflow-hidden rounded-full bg-zinc-100" role="progressbar" :aria-valuenow="uploadProgress" :aria-valuemin="0" :aria-valuemax="100" aria-label="文件上传进度"><div class="h-full rounded-full bg-zinc-950 transition-all duration-300" :style="{ width: `${uploadProgress}%` }"></div></div>
          <p class="mt-3 text-xs leading-5 text-zinc-500">提交后由管理员审核。请确认资料不含隐私信息，并可公开分享。</p>
        </section>
        <section class="rounded-xl border border-zinc-200 bg-white p-5 shadow-sm" aria-labelledby="upload-quota-title">
          <h2 id="upload-quota-title" class="text-sm font-medium">{{ anonymous ? '匿名投稿共享空间' : '上传额度' }}</h2>
          <p v-if="anonymous" class="mt-2 text-xs leading-5 text-zinc-600">所有游客共用，每次最多 {{ formatBytes(maxBatchSize) }}。提交后可在此浏览器查看审核结果，无法编辑。</p>
          <p v-if="configState === 'loading'" role="status" class="mt-3 text-sm text-zinc-600">正在刷新上传额度，可先选择文件。</p>
          <p v-else-if="configState === 'error'" role="alert" class="mt-3 text-sm text-red-700">暂时无法获取上传额度。<button type="button" class="underline" @click="loadUploadConfig">重试</button></p>
          <template v-else>
            <div class="mt-3 flex items-baseline justify-between gap-2 text-xs tabular-nums"><span class="text-zinc-500">已用 {{ formatBytes(quotaUsed) }}</span><span class="text-zinc-500">共 {{ formatBytes(quotaLimit) }}</span></div>
            <div class="mt-2 h-1.5 overflow-hidden rounded-full bg-zinc-100" role="meter" :aria-valuenow="quotaUsed" :aria-valuemin="0" :aria-valuemax="quotaLimit" aria-label="已使用上传额度"><div class="h-full rounded-full bg-zinc-500" :style="{ width: `${quotaLimit > 0 ? Math.min(100, quotaUsed / quotaLimit * 100) : 0}%` }"></div></div>
            <p class="mt-3 text-xs text-zinc-500">剩余 <span class="font-medium tabular-nums text-zinc-950">{{ formatBytes(quotaRemaining) }}</span></p>
          </template>
        </section>
      </aside>
    </div>

    <section v-if="lastSubmittedRequest" role="status" class="mt-6 flex items-start gap-3 rounded-lg border border-zinc-200 bg-white p-4 text-sm shadow-sm">
      <CheckCircle2 class="mt-0.5 h-5 w-5 shrink-0 text-zinc-600" aria-hidden="true" />
      <div class="min-w-0">
        <p class="font-medium text-zinc-950">投稿 #{{ lastSubmittedRequest.id }} {{ submissionState[lastSubmittedRequest.status] }}</p>
        <p class="mt-1 break-words text-sm leading-6 text-zinc-500">
          共 {{ lastSubmittedRequest.files.length }} 个文件，{{ lastSubmittedRequest.status === 'approved' ? '已归档到' : '投稿目录' }}
          <span class="break-all text-zinc-700">{{ lastSubmittedRequest.target_path }}</span>。
          <template v-if="lastSubmittedRequest.status === 'pending'">{{ lastSubmittedRequest.uploaded_by ? '审核结果会通过站内信和邮件告知，待审核期间可在下方编辑。' : '请在此浏览器的匿名投稿记录中查看审核结果。' }}</template>
        </p>
      </div>
    </section>

    <ResourceUploadHistory class="mt-8" :records="uploadHistory" :loading="historyLoading" :error="historyError" v-model:filter="selectedHistoryFilter" :highlighted-request-id="highlightedRequestId" :expanded-record-ids="expandedRecordIds" @refresh="refreshUploadData" @toggle-files="toggleRecordFiles" @edit="openEditDialog" />

      <ShadcnModal
        :show="directoryModalOpen"
        :mask-closable="!isSubmitting"
        :close-on-esc="!isSubmitting"
        title="选择目标目录"
        @update:show="handleDirectoryModalShow"
      >
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="directory-modal-title"
          class="flex max-h-[calc(100dvh-0.75rem)] w-[calc(100vw-0.75rem)] max-w-2xl flex-col overflow-hidden rounded-xl border border-zinc-200 bg-white shadow-lg sm:max-h-[calc(100dvh-3rem)] sm:w-[calc(100vw-3rem)]"
        >
          <div class="flex shrink-0 items-start justify-between gap-4 border-b border-zinc-200 px-4 py-4 sm:px-6">
            <div>

              <h2 id="directory-modal-title" class="text-lg font-semibold tracking-tight text-zinc-950">选择目标目录</h2>
              <p class="mt-1 text-sm text-zinc-500">确认后还可以在提交前再次更改。</p>
            </div>
            <button
              type="button"
              class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-zinc-400 transition hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50"
              aria-label="关闭目录选择窗口"
              :disabled="isSubmitting"
              @click="cancelDirectorySelection"
            >
              <X class="h-5 w-5" />
            </button>
          </div>

          <div class="min-h-0 flex-1 overflow-y-auto px-4 py-4 sm:px-6 sm:py-5">
            <p v-if="fileError" role="alert" class="mb-3 break-all text-sm text-amber-800">{{ fileError }}</p>
            <ResourceDirectoryPicker
              v-model:path="directoryDraftPath"
              v-model:create-new-folder="directoryDraftCreateNewFolder"
              v-model:new-folder-name="directoryDraftNewFolderName"
              :preview-relative-paths="selectedRelativePaths" :disabled="isSubmitting"
              input-id="submission-new-folder-name"
            />
          </div>

          <div class="flex shrink-0 items-center justify-end gap-3 border-t border-zinc-200 bg-white px-4 py-3 sm:px-6 sm:py-4">
            <button
              type="button"
              :class="secondaryButtonClass"
              :disabled="isSubmitting"
              @click="cancelDirectorySelection"
            >
              取消
            </button>
            <button
              type="button"
              :class="primaryButtonClass"
              :disabled="!canConfirmDirectory || isSubmitting"
              @click="confirmDirectorySelection"
            >
              确认目录
            </button>
          </div>
        </div>
      </ShadcnModal>

    <div v-if="editingRequest && !editDialog" role="status" class="fixed bottom-5 left-1/2 z-40 flex -translate-x-1/2 items-center gap-3 whitespace-nowrap rounded-lg border bg-white px-4 py-3 text-sm shadow-md">
      <Loader2 class="h-4 w-4 animate-spin" aria-hidden="true" />
      正在加载投稿 #{{ editingRequest.id }} 的编辑窗口
      <button type="button" class="underline" @click="editingRequest = null">取消加载</button>
    </div>
    <component :is="editDialog" v-if="editingRequest && editDialog"
      :record="editingRequest"
      :creating="isSubmitting"
      :limits="limits"
      :config-state="configState"
      :quota-remaining="quotaRemaining"
      :history-loading="historyLoading"
      :load-history="loadUploadHistory"
      @refresh="loadUploadConfig"
      @saved="finishEdit"
      @close="editingRequest = null"
    />
  </AppPageLayout>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { AlertCircle, ArrowUpRight, CheckCircle2, Folder, Loader2, Upload, X } from 'lucide-vue-next'
import ShadcnModal from '@/components/common/ShadcnModal.vue'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { api } from '@/lib/requests'
import { identityRevision, requestIdentity } from '@/lib/requestIdentity'
import { requestCaptchaProof } from '@/lib/captchaChallenge'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'
import AppPageLayout from '@/components/layout/AppPageLayout.vue'
import ResourceDirectoryPicker from '@/components/upload/ResourceDirectoryPicker.vue'
import ResourceUploadHistory from '@/components/upload/ResourceUploadHistory.vue'
import UploadSelectionList from './UploadSelectionList.vue'
import { primaryButtonClass, secondaryButtonClass } from './uploadControls'
import { createUploadRequestId, getErrorMessage, uploadFormData, useUploadProgress } from './uploadForm'
import { formatBytes, uploadTarget, useUploadFiles } from './useUploadFiles'

const message = useShadcnToast()
const DEFAULT_MAX_FILE_COUNT = 20
const DEFAULT_MAX_FILE_SIZE = 100 * 1024 * 1024
const DEFAULT_ALLOWED_EXTENSIONS = new Set([
  '.7z', '.avif', '.bmp', '.bz2', '.csv', '.doc', '.docx', '.gif', '.gz',
  '.heic', '.heif', '.ico', '.jfif', '.jpeg', '.jpg', '.md', '.ods', '.odp',
  '.odt', '.pdf', '.png', '.ppt', '.pptx', '.rar', '.svg', '.tar', '.tif',
  '.tiff', '.txt', '.webp', '.xls', '.xlsx', '.xz', '.zip',
])

type UploadHistoryFilter = 'all' | 'processing' | 'approved' | 'issues'

const continueAfterLogin = ref(false)
let formOwner = requestIdentity()
const isDragging = ref(false)
const currentPath = ref('/')
const createNewFolder = ref(false)
const newFolderName = ref('')
const targetConfirmed = ref(false)
const directoryModalOpen = ref(false)
const directoryDraftPath = ref('/')
const directoryDraftCreateNewFolder = ref(false)
const directoryDraftNewFolderName = ref('')
const { busy: isSubmitting, progress: uploadProgress, stage: uploadStage, start, onUploadProgress } = useUploadProgress()
const submitError = ref('')
const uploadHistory = ref<ResourceUploadRequest[]>([])
const historyLoading = ref(false)
const historyError = ref('')
const selectedHistoryFilter = ref<UploadHistoryFilter>('all')
const expandedRecordIds = ref<number[]>([])
const submissionState = { pending: '已提交', rejected: '已退回', approved: '已通过', publishing: '发布中', publish_failed: '发布失败' }
const lastSubmittedId = ref<number>()
const lastSubmittedRequest = computed(() => uploadHistory.value.find(item => item.id === lastSubmittedId.value))
let historyVersion = 0
const highlightedRequestId = ref<number | null>(null)

const editingRequest = ref<ResourceUploadRequest | null>(null)
const editDialog = shallowRef<typeof import('./ResourceUploadEditDialog.vue')['default']>()
const maxFileCount = ref(DEFAULT_MAX_FILE_COUNT)
const maxFileSize = ref(DEFAULT_MAX_FILE_SIZE)
const allowedExtensions = ref(DEFAULT_ALLOWED_EXTENSIONS)
const quotaLimit = ref(1024 ** 3)
const quotaUsed = ref(0)
const quotaRemaining = ref(1024 ** 3)
const anonymous = ref<boolean>()
const configState = ref<'loading' | 'ready' | 'error'>('loading')
const configReady = computed(() => configState.value === 'ready')
let configVersion = 0
const maxBatchSize = ref(DEFAULT_MAX_FILE_SIZE)
const serverFull = ref(false)
let uploadHistoryRefreshTimer: ReturnType<typeof setInterval> | undefined
let highlightTimer: ReturnType<typeof setTimeout> | undefined
const limits = { maxFileCount, maxFileSize, allowedExtensions }
const {
  files: selectedFiles, error: fileError, chooseFiles, handleFileInput, totalSize, acceptExtensions,
  remove: removeSelected, clear: clearSelection, locked: selectionLocked,
  scanning, cancelScan, handleDrop: scanDrop,
} = useUploadFiles(limits, {
  disabled: () => isSubmitting.value || !!editingRequest.value,
  onAdded: () => { if (!targetConfirmed.value && !directoryModalOpen.value) openDirectoryModal() },
})
watch(identityRevision, cancelScan, { flush: 'sync' })

// A failed submission can be retried after switching back to its directory.
// Replacing files invalidates all keys, even for the same name, size and timestamp.
const requestIdsByTarget = new Map<string, string>()
watch(selectedFiles, () => {
  continueAfterLogin.value = false
  requestIdsByTarget.clear()
}, { flush: 'sync' })

// The server normally grants 120 seconds. Count the upload itself against this shorter window.
const GUEST_PROOF_RETRY_MS = 30_000
type GuestRetryProof = { requestId: string; proof: string; expiresAt: number }
let guestRetryProof: GuestRetryProof | undefined
let guestRetryTimer: ReturnType<typeof setTimeout> | undefined
let guestProofGeneration = 0
const clearGuestRetryProof = () => {
  guestProofGeneration++
  guestRetryProof = undefined
  clearTimeout(guestRetryTimer)
  guestRetryTimer = undefined
}
watch([anonymous, selectedFiles, currentPath, createNewFolder, newFolderName], clearGuestRetryProof, { flush: 'sync' })

const guestLimit = computed(() => {
  if (!configReady.value || !anonymous.value) return ''
  if (serverFull.value || quotaRemaining.value <= 0 || totalSize.value > quotaRemaining.value) return '匿名投稿空间不足。'
  if (totalSize.value > maxBatchSize.value) return `匿名投稿每次最多 ${formatBytes(maxBatchSize.value)}。`
  return ''
})
const selectedRelativePaths = computed(() => selectedFiles.value.map((item) => item.relativePath))
const target = computed(() => uploadTarget(currentPath.value, createNewFolder.value, newFolderName.value))
const finalTargetPath = computed(() => target.value.path)
const directoryDraft = computed(() => uploadTarget(
  directoryDraftPath.value, directoryDraftCreateNewFolder.value, directoryDraftNewFolderName.value,
))
const canConfirmDirectory = computed(() => !scanning.value && selectedFiles.value.length > 0
  && !directoryDraft.value.invalidName && !directoryDraft.value.rootBlocked)
const canSubmit = computed(
  () => !selectionLocked.value
    && configReady.value
    && !guestLimit.value
    && selectedFiles.value.length > 0
    && targetConfirmed.value
    && !target.value.rootBlocked && !target.value.invalidName
    && totalSize.value <= quotaRemaining.value,
)
const submitButtonText = computed(() => {
  if (!isSubmitting.value) return '提交审核'
  if (uploadStage.value === 'verifying') return '等待验证'
  if (uploadStage.value === 'confirming') return '文件已上传，正在创建投稿记录…'
  return `正在上传 ${uploadProgress.value}%`
})
const openDirectoryModal = () => {
  if (!selectedFiles.value.length || selectionLocked.value) return
  directoryDraftPath.value = currentPath.value
  directoryDraftCreateNewFolder.value = targetConfirmed.value ? createNewFolder.value : false
  directoryDraftNewFolderName.value = targetConfirmed.value ? newFolderName.value : ''
  submitError.value = ''
  directoryModalOpen.value = true
}

const cancelDirectorySelection = () => {
  if (!isSubmitting.value) directoryModalOpen.value = false
}

const handleDirectoryModalShow = (show: boolean) => {
  if (!show) cancelDirectorySelection()
}

const confirmDirectorySelection = () => {
  if (!canConfirmDirectory.value || isSubmitting.value) return
  currentPath.value = directoryDraftPath.value
  createNewFolder.value = directoryDraftCreateNewFolder.value
  newFolderName.value = directoryDraft.value.name
  targetConfirmed.value = true
  submitError.value = ''
  directoryModalOpen.value = false
}

const handleDrop = (event: DragEvent) => {
  isDragging.value = false
  if (!formOwner.signal.aborted) void scanDrop(event)
}

const handleDragLeave = (event: DragEvent) => {
  const currentTarget = event.currentTarget as HTMLElement
  const relatedTarget = event.relatedTarget as Node | null
  if (!relatedTarget || !currentTarget.contains(relatedTarget)) isDragging.value = false
}

const resetTarget = () => {
  targetConfirmed.value = false
  createNewFolder.value = false
  newFolderName.value = ''
  directoryModalOpen.value = false
}

const removeFile = (id: string) => {
  removeSelected(id)
  if (!selectedFiles.value.length) resetTarget()
}

const resetSelectedFiles = () => {
  clearSelection()
  resetTarget()
}

const clearFiles = () => {
  if (!selectionLocked.value) resetSelectedFiles()
}

const toggleRecordFiles = (requestId: number) => {
  expandedRecordIds.value = expandedRecordIds.value.includes(requestId)
    ? expandedRecordIds.value.filter((id) => id !== requestId)
    : [...expandedRecordIds.value, requestId]
}

const openEditDialog = (record: ResourceUploadRequest) => {
  if (editingRequest.value || formOwner.signal.aborted) return
  if (scanning.value) {
    message.warning('请先等待扫描结束或取消扫描。')
    return
  }
  editingRequest.value = record
}

watch(editingRequest, (record, _, onCleanup) => {
  if (!record || editDialog.value) return
  const { signal } = formOwner
  let cancelled = false
  const fail = () => {
    if (cancelled || signal.aborted) return
    editingRequest.value = null
    message.error('编辑窗口加载失败，请再次点击“编辑投稿”重试。')
  }
  const timeout = setTimeout(fail, 15_000)
  onCleanup(() => {
    cancelled = true
    clearTimeout(timeout)
  })
  void import('./ResourceUploadEditDialog.vue').then(({ default: dialog }) => {
    if (cancelled || signal.aborted) return
    clearTimeout(timeout)
    const current = uploadHistory.value.find(item => item.id === record.id)
    if (!current?.can_edit) {
      editingRequest.value = null
      message.warning('此投稿已无法编辑，请查看最新的投稿记录。')
      return
    }
    editDialog.value = dialog
    editingRequest.value = current
  }, fail)
}, { flush: 'sync' })

const loadUploadConfig = async () => {
  const { signal } = requestIdentity()
  const version = ++configVersion
  configState.value = 'loading'
  try {
    const response = await api.get({ url: '/api/upload/config/' })
    if (signal.aborted || version !== configVersion) return
    if (response.status !== 200) throw new Error('配置加载失败')
    const guest = Boolean(response.content.anonymous)
    if (anonymous.value !== undefined && anonymous.value !== guest) {
      cancelScan()
      uploadHistory.value = []
      lastSubmittedId.value = undefined
      submitError.value = ''
      requestIdsByTarget.clear()
      editingRequest.value = null
      void loadUploadHistory()
    }
    anonymous.value = guest
    serverFull.value = false
    maxBatchSize.value = response.content.max_batch_size ?? DEFAULT_MAX_FILE_SIZE
    maxFileCount.value = response.content.max_file_count
    maxFileSize.value = response.content.max_file_size
    allowedExtensions.value = new Set(response.content.allowed_extensions)
    quotaLimit.value = response.content.quota.limit
    quotaUsed.value = response.content.quota.used
    quotaRemaining.value = response.content.quota.remaining
    configState.value = 'ready'
  } catch {
    if (!signal.aborted && version === configVersion) configState.value = 'error'
  }
}

const loadUploadHistory = async () => {
  const version = ++historyVersion
  const { signal } = requestIdentity()
  historyLoading.value = true
  historyError.value = ''
  try {
    const response = await api.get({ url: '/api/upload/request/' })
    if (signal.aborted || version !== historyVersion) return
    if (response.status !== 200) {
      historyError.value = getErrorMessage(response.errors, '投稿记录加载失败')
      return
    }
    uploadHistory.value = [...response.content.upload_requests].sort(
      (a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime(),
    )
    return uploadHistory.value
  } catch {
    if (!signal.aborted && version === historyVersion) historyError.value = '暂时无法加载投稿记录'
  } finally {
    if (!signal.aborted && version === historyVersion) historyLoading.value = false
  }
}

// A signed-in account leaving this route always destroys the component.
// Only an explicit login from the full guest pool may carry selected files.
watch(identityRevision, () => {
  formOwner = requestIdentity()
  if (!continueAfterLogin.value || isSubmitting.value) resetSelectedFiles()
  continueAfterLogin.value = false
  requestIdsByTarget.clear()
  clearGuestRetryProof()
  editingRequest.value = null
  uploadHistory.value = []
  lastSubmittedId.value = undefined
  expandedRecordIds.value = []
  submitError.value = ''
  anonymous.value = undefined
  void loadUploadConfig()
  void loadUploadHistory()
})

const recordSubmission = (uploadRequest: ResourceUploadRequest) => {
  const refresh = historyLoading.value
  historyVersion++
  historyLoading.value = false
  const existingIndex = uploadHistory.value.findIndex((item) => item.id === uploadRequest.id)
  if (existingIndex >= 0) {
    uploadHistory.value = uploadHistory.value.map((item) =>
      item.id === uploadRequest.id ? uploadRequest : item,
    )
  }
  else {
    uploadHistory.value = [uploadRequest, ...uploadHistory.value]
  }
  // The pending GET may predate this write and contain other, older uploads.
  if (refresh) void loadUploadHistory()
}

const completeSubmission = async (uploadRequest: ResourceUploadRequest) => {
  recordSubmission(uploadRequest)
  selectedHistoryFilter.value = 'all'
  lastSubmittedId.value = uploadRequest.id
  highlightedRequestId.value = uploadRequest.id
  if (highlightTimer) clearTimeout(highlightTimer)
  highlightTimer = setTimeout(() => {
    highlightedRequestId.value = null
  }, 6000)
  await nextTick()
  document.getElementById(`upload-record-${uploadRequest.id}`)?.scrollIntoView({
    behavior: 'smooth',
    block: 'center',
  })
}

const submitOrRecoverUpload = async (formData: FormData, requestId: string) => {
  const { signal } = requestIdentity()
  try {
    const headers: Record<string, string> = {}
    const retry = guestRetryProof
    clearGuestRetryProof()
    const generation = guestProofGeneration
    let fresh: GuestRetryProof | undefined
    if (anonymous.value) {
      if (retry?.requestId === requestId && retry.expiresAt > Date.now()) {
        headers['X-Captcha-Proof'] = retry.proof
      } else {
        uploadStage.value = 'verifying'
        const proof = await requestCaptchaProof('guest_upload')
        if (!proof || signal.aborted || generation !== guestProofGeneration) return
        fresh = { requestId, proof, expiresAt: Date.now() + GUEST_PROOF_RETRY_MS }
        headers['X-Captcha-Proof'] = proof
      }
      headers['X-Upload-Bytes'] = String(totalSize.value)
      uploadStage.value = 'uploading'
    }
    const response = await api.post({
      url: '/api/upload/request/',
      query: formData,
      options: { headers },
      onUploadProgress,
    })
    if (signal.aborted) return
    if (response.status >= 400 && response.status < 500) {
      // Only this admission rejection precedes proof consumption. Never replay automatically.
      if (fresh && generation === guestProofGeneration && response.status === 429
        && response.errors?.length === 1 && response.errors[0]?.field === 'files'
        && response.errors[0].err_code === 'throttled') {
        const remaining = fresh.expiresAt - Date.now()
        if (remaining > 0) {
          guestRetryProof = fresh
          guestRetryTimer = setTimeout(clearGuestRetryProof, remaining)
        }
      }
      if (response.errors?.some(error => error.err_code === 'upload_session_changed')) {
        await loadUploadConfig()
        submitError.value = '登录状态已变化，请确认上传额度后重新提交。'
        return
      }
      if (response.errors?.some(error => error.err_code === 'guest_upload_full')) {
        serverFull.value = true
        return
      }
      submitError.value = getErrorMessage(response.errors, '提交失败，请检查文件后重试')
      return
    }
    const submitted = response.content.upload_request
    if (response.status !== 201 || !submitted || (submitted.client_request_id && submitted.client_request_id !== requestId)) {
      throw new Error('无法确认投稿结果')
    }
    return submitted
  } catch (error) {
    if (signal.aborted) return
    // A proxy error or lost response can arrive after the server commits the upload.
    const records = await loadUploadHistory()
    if (signal.aborted) return
    const recovered = records?.find(item => item.client_request_id === requestId)
    if (recovered) return recovered
    const reason = error instanceof Error ? error.message : '无法确认投稿结果'
    submitError.value = `${reason}。已保留所选文件，请稍后重试。`
  }
}

const submitUpload = async () => {
  if (selectionLocked.value || formOwner.signal.aborted) return
  submitError.value = ''
  if (!selectedFiles.value.length) {
    submitError.value = '请先选择要投稿的文件'
    return
  }
  if (!targetConfirmed.value) {
    submitError.value = '请先选择并确认目标目录'
    openDirectoryModal()
    return
  }
  if (createNewFolder.value && !newFolderName.value) {
    submitError.value = '请输入新文件夹名称'
    return
  }
  if (target.value.rootBlocked) {
    submitError.value = '禁止直接投稿到根目录，请选择子目录或新建文件夹'
    return
  }
  if (target.value.invalidName) {
    submitError.value = '文件夹名称不能包含斜杠，也不能是 . 或 ..'
    return
  }

  if (!configReady.value || guestLimit.value) return
  if (totalSize.value > quotaRemaining.value) {
    submitError.value = '所选文件超过剩余上传额度，请减少文件后重试。'
    return
  }

  const targetKey = JSON.stringify([currentPath.value, createNewFolder.value ? newFolderName.value : null])
  const clientRequestId = requestIdsByTarget.get(targetKey) ?? createUploadRequestId()
  if (!clientRequestId) {
    submitError.value = '请升级或更换浏览器后重试。'
    return
  }
  requestIdsByTarget.set(targetKey, clientRequestId)
  const formData = uploadFormData({ clientRequestId }, target.value, selectedFiles.value)

  start()
  lastSubmittedId.value = undefined
  const { signal } = formOwner
  try {
    const submitted = await submitOrRecoverUpload(formData, clientRequestId)
    if (!submitted || signal.aborted) return
    uploadProgress.value = 100
    resetSelectedFiles()
    await completeSubmission(submitted)
    if (signal.aborted) return
    message.success(`投稿 #${submitted.id} 已提交，请等待管理员审核`)
    void loadUploadConfig()
  } finally {
    uploadStage.value = 'idle'
  }
}

const finishEdit = (record: ResourceUploadRequest) => {
  recordSubmission(record)
  editingRequest.value = null
  message.success(`投稿 #${record.id} 已更新${record.status === 'pending' ? '，当前为待审核状态' : ''}`)
  void loadUploadConfig()
}

const refreshUploadData = () => {
  void loadUploadConfig()
  void loadUploadHistory()
}

const refreshUploadHistoryWhenVisible = async () => {
  if (
    document.visibilityState === 'visible'
    && !historyLoading.value
    && uploadHistory.value.some(record => record.status === 'pending' || record.status === 'publishing'
      || (record.status === 'rejected' && !record.files_deleted_at && record.files_expires_at
        && Date.parse(record.files_expires_at) <= Date.now()))
  ) {
    const before = new Map(uploadHistory.value.map(record => [record.id, record]))
    const records = await loadUploadHistory()
    if (records && (before.size !== records.length || records.some(record => {
      const old = before.get(record.id)
      return !old || old.status !== record.status || old.files_deleted_at !== record.files_deleted_at
        || old.total_size !== record.total_size
    }))) void loadUploadConfig()
  }
}

const refreshOnReturn = () => {
  if (document.visibilityState !== 'visible' || isSubmitting.value) return
  void loadUploadConfig()
  refreshUploadHistoryWhenVisible()
}

onMounted(() => {
  loadUploadConfig()
  loadUploadHistory()
  window.addEventListener('focus', refreshOnReturn)
  document.addEventListener('visibilitychange', refreshOnReturn)
  uploadHistoryRefreshTimer = setInterval(refreshUploadHistoryWhenVisible, 60_000)
})

onUnmounted(() => {
  clearGuestRetryProof()
  window.removeEventListener('focus', refreshOnReturn)
  document.removeEventListener('visibilitychange', refreshOnReturn)
  if (uploadHistoryRefreshTimer) clearInterval(uploadHistoryRefreshTimer)
  if (highlightTimer) clearTimeout(highlightTimer)
})
</script>
