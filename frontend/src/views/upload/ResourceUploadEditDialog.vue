<template>
  <ShadcnModal
    :show="true"
    :mask-closable="!submitting"
    :close-on-esc="!submitting"
    title="编辑投稿"
    @update:show="show => { if (!show) closeEditDialog() }"
  >
    <div class="flex max-h-[calc(100dvh-0.75rem)] w-[calc(100vw-0.75rem)] max-w-4xl flex-col overflow-hidden rounded-xl border border-zinc-200 bg-white shadow-lg sm:max-h-[calc(100dvh-3rem)] sm:w-[calc(100vw-3rem)]" :aria-busy="submitting">
      <div class="flex shrink-0 items-start justify-between gap-4 border-b border-zinc-200 bg-white px-4 py-4 sm:px-6">
        <div>
          <p class="text-xs text-zinc-500">投稿 #{{ editingRequest.id }}</p>
          <h2 id="edit-upload-title" class="mt-1 text-lg font-semibold tracking-tight text-zinc-950">编辑投稿</h2>
          <p class="mt-1 text-sm text-zinc-500">
            {{ editingRequest.status === 'rejected' ? '保存后将重新进入待审核状态。' : '保存后会更新当前待审核内容。' }}
          </p>
        </div>
        <button
          type="button"
          class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-zinc-400 transition hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50"
          aria-label="关闭编辑窗口"
          :disabled="submitting"
          @click="closeEditDialog"
        >
          <X class="h-5 w-5" />
        </button>
      </div>

      <div v-if="editConflict" role="alert" class="max-h-[35dvh] shrink-0 overflow-y-auto border-b border-amber-200 bg-amber-50 px-4 py-3 text-sm text-amber-950 sm:px-6">
        <p v-if="editConflict.failed">暂时无法核对最新投稿。已保留当前修改，请重新检查。</p>
        <p v-else-if="!editConflict.latest?.can_edit">这份投稿已无法编辑，当前修改未提交。</p>
        <p v-else-if="canKeepEdits">管理员已退回投稿。退回原因：{{ editConflict.latest.rejection_reason }}</p>
        <p v-else>其他窗口已提交新版。请先核对文件，载入新版会放弃本窗口选择的文件和目录修改。</p>
        <p class="mt-1 break-all">本窗口拟提交 {{ resultFileCount }} 个文件（新增 {{ selectedFiles.length }} 个，删除 {{ removedExistingFileIds.length }} 个），共 {{ totalSizeDisplay }}，目录 {{ finalTargetPath }}。</p>
        <button v-if="editConflict.failed" type="button" class="mt-2 underline" :disabled="historyLoading" @click="checkEditConflict(editingRequest.id)">重新检查</button>
        <button v-else-if="canKeepEdits" type="button" class="mt-2 underline" @click="keepEdits">已阅读退回原因，保留修改继续编辑</button>
        <button v-else-if="editConflict.latest?.can_edit" type="button" class="mt-2 underline" @click="loadRecord(editConflict.latest)">放弃本地修改并载入新版</button>
      </div>
      <div v-else-if="editUnconfirmed && !submitting" role="alert" class="shrink-0 border-b border-amber-200 bg-amber-50 px-4 py-3 text-sm text-amber-950 sm:px-6">
        暂时无法确认是否保存成功。已保留修改，可直接核对，无需重新上传。
        <button type="button" class="underline" @click="recheckEdit">核对保存结果</button>
      </div>
      <div class="min-h-0 flex-1 overflow-y-auto overscroll-contain p-4 sm:p-6">
        <fieldset :disabled="submitting || !!editConflict" class="grid min-w-0 gap-6 lg:grid-cols-2 disabled:opacity-70">
        <section>
          <div class="flex items-center justify-between gap-3">
            <div>
              <h3 class="text-sm font-medium text-zinc-950">之前上传的文件</h3>
              <p class="mt-1 text-xs text-zinc-500">点击删除可将文件标记为移除，再次点击可以撤销。</p>
            </div>
            <span class="shrink-0 rounded-md border border-zinc-200 px-2 py-0.5 text-xs tabular-nums text-zinc-500">
              保留 {{ keptExistingFileCount }}
            </span>
          </div>

          <ul class="mt-4 max-h-64 space-y-2 overflow-y-auto pr-1">
            <li
              v-for="file in editingRequest.files"
              :key="file.id"
              class="flex items-center gap-3 rounded-md border px-3 py-3 transition"
              :class="removedExistingFileIds.includes(file.id)
                ? 'border-red-100 bg-red-50/70 opacity-65'
                : 'border-zinc-200 bg-white'"
            >
              <component :is="getFileIcon(file.original_name)" class="h-5 w-5 shrink-0 text-zinc-500" />
              <div class="min-w-0 flex-1">
                <p
                  class="truncate text-sm font-medium"
                  :class="removedExistingFileIds.includes(file.id) ? 'text-red-500 line-through' : 'text-zinc-800'"
                  :title="file.relative_path"
                >
                  {{ file.relative_path }}
                </p>
                <p class="mt-0.5 text-xs text-zinc-400">{{ file.size_display }}</p>
              </div>
              <button
                type="button"
                class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50"
                :class="removedExistingFileIds.includes(file.id)
                  ? 'text-zinc-500 hover:bg-white hover:text-zinc-800'
                  : 'text-zinc-400 hover:bg-red-50 hover:text-red-600'"
                :aria-label="removedExistingFileIds.includes(file.id) ? `撤销删除 ${file.relative_path}` : `删除 ${file.relative_path}`"
                @click="toggleExistingFileRemoval(file.id)"
              >
                <RotateCcw v-if="removedExistingFileIds.includes(file.id)" class="h-4 w-4" />
                <Trash2 v-else class="h-4 w-4" />
              </button>
            </li>
          </ul>

          <div class="mt-6 flex items-center justify-between gap-3">
            <div>
              <h3 class="text-sm font-medium text-zinc-950">追加新文件</h3>
              <p class="mt-1 text-xs text-zinc-500">可选择文件或整个文件夹。</p>
            </div>
            <span class="text-xs font-semibold text-zinc-500">{{ resultFileCount }} / {{ maxFileCount }}</span>
          </div>

          <input
            ref="fileInput"
            class="hidden"
            type="file"
            multiple
            :accept="acceptExtensions"
            @change="handleFileInput"
          />
          <input
            ref="folderInput"
            class="hidden"
            type="file"
            multiple
            webkitdirectory
            @change="handleFileInput"
          />
          <div class="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
            <button
              type="button"
              :class="secondaryButtonClass"
              @click="chooseFiles()"
            >
              <Plus class="h-4 w-4" />
              添加文件
            </button>
            <button
              type="button"
              :class="secondaryButtonClass"
              @click="chooseFiles(true)"
            >
              <FolderPlus class="h-4 w-4" />
              添加文件夹
            </button>
          </div>

          <UploadSelectionList v-if="selectedFiles.length" compact :files="selectedFiles"
            :disabled="submitting || !!editConflict" @remove="removeFile" />
          <p v-if="fileError" role="alert" class="mt-3 rounded-md border border-red-200 px-3 py-2 text-sm leading-5 text-red-600">{{ fileError }}</p>
        </section>

        <section>
          <h3 class="text-sm font-medium text-zinc-950">修改上传目录</h3>
          <p class="mt-1 text-xs text-zinc-500">请选择资料审核通过后要归档的位置。</p>
          <div class="mt-4">
            <ResourceDirectoryPicker
              v-model:path="currentPath"
              v-model:create-new-folder="createNewFolder"
              v-model:new-folder-name="newFolderName" :disabled="submitting"
              compact
              input-id="edit-new-folder-name"
            />
          </div>

          <div class="mt-5 rounded-md border border-zinc-200 bg-zinc-50/50 px-4 py-3 text-sm">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <span class="text-zinc-500">保存后文件</span>
              <span class="font-medium tabular-nums text-zinc-950">{{ resultFileCount }} 个 · {{ totalSizeDisplay }}</span>
            </div>
            <div class="mt-2 grid grid-cols-2 gap-2 border-t border-zinc-200 pt-2 text-xs">
              <span class="text-zinc-500">删除 {{ removedExistingFileIds.length }} 个</span>
              <span class="text-right text-zinc-500">新增 {{ selectedFiles.length }} 个</span>
            </div>
            <div v-if="directoryChanged" class="mt-2 border-t border-zinc-200 pt-2 text-xs">
              <p class="text-zinc-400">目录变更</p>
              <p class="mt-1 break-all text-zinc-600">{{ editingRequest.target_path }}</p>
              <p class="my-1 text-zinc-400">↓</p>
              <p class="break-all font-medium text-zinc-950">{{ finalTargetPath }}</p>
            </div>
            <p v-if="!changed && editingRequest.status === 'pending'" class="mt-2 text-xs text-zinc-500">尚未修改</p>
            <p v-if="editingRequest.status === 'rejected'" class="mt-2 border-t border-zinc-200 pt-2 text-xs font-medium text-amber-700">
              保存后将清除原退回原因，并重新进入待审核状态。
            </p>
          </div>
          <p v-if="configState === 'loading'" role="status" class="mt-3 text-sm text-zinc-600">正在刷新上传额度，刷新后可保存。</p>
          <p v-else-if="configState === 'error'" role="alert" class="mt-3 text-sm text-red-700">暂时无法获取上传额度。<button type="button" class="underline" @click="emit('refresh')">重试</button></p>
          <p v-else-if="!editUnconfirmed && totalSize > availableQuota" role="alert" class="mt-3 rounded-md border border-red-200 px-3 py-2 text-sm leading-5 text-red-600">修改后文件超过可用上传额度，请减少文件后重试。</p>
          <p v-if="submitError" role="alert" class="mt-3 rounded-md border border-red-200 px-3 py-2 text-sm leading-5 text-red-600">{{ submitError }}</p>
        </section>
      </fieldset>
      </div>

      <div class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-zinc-200 bg-white px-4 py-3 sm:px-6 sm:py-4">
        <button
          type="button"
          :class="secondaryButtonClass"
          :disabled="submitting"
          @click="closeEditDialog"
        >
          取消
        </button>
        <button
          type="button"
          :class="[primaryButtonClass, 'min-h-10 h-auto py-2']"
          :disabled="!canSaveEdit"
          @click="saveEdit"
        >
          <Loader2 v-if="submitting" class="h-4 w-4 animate-spin" />
          <Save v-else class="h-4 w-4" />
          {{ submitButtonText }}
        </button>
      </div>
    </div>
  </ShadcnModal>
</template>

<script setup lang="ts">
import { computed, inject, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { matchedRouteKey, onBeforeRouteLeave } from 'vue-router'
import { FolderPlus, Loader2, Plus, RotateCcw, Save, Trash2, X } from 'lucide-vue-next'
import ShadcnModal from '@/components/common/ShadcnModal.vue'
import ResourceDirectoryPicker from '@/components/upload/ResourceDirectoryPicker.vue'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import { requestIdentity } from '@/lib/requestIdentity'
import { api } from '@/lib/requests'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'
import UploadSelectionList from './UploadSelectionList.vue'
import { getFileIcon, primaryButtonClass, secondaryButtonClass } from './uploadControls'
import { createUploadRequestId, getErrorMessage, uploadFormData, useUploadProgress } from './uploadForm'
import { conflictingPath, formatBytes, uploadTarget, useUploadFiles, type UploadLimits } from './useUploadFiles'

const props = defineProps<{
  record: ResourceUploadRequest
  creating: boolean
  limits: UploadLimits
  configState: 'loading' | 'ready' | 'error'
  quotaRemaining: number
  historyLoading: boolean
  loadHistory: () => Promise<ResourceUploadRequest[] | undefined>
}>()
const emit = defineEmits<{ close: []; saved: [record: ResourceUploadRequest]; refresh: [] }>()
const dialog = useShadcnDialog()
const { signal } = requestIdentity()
let active = true
const isCurrent = () => active && !signal.aborted

// Hold the revision the user opened, even while the parent refreshes its history.
const editingRequest = shallowRef(props.record)
const editConflict = shallowRef<{ latest?: ResourceUploadRequest; failed: boolean }>()
const canKeepEdits = computed(() => {
  const latest = editConflict.value?.latest
  const original = editingRequest.value
  return original.status === 'pending' && latest?.status === 'rejected' && latest.can_edit
    && latest.id === original.id && latest.revision === original.revision
    && latest.target_path === original.target_path && latest.creates_new_folder === original.creates_new_folder
    && latest.files.length === original.files.length
    && latest.files.every(file => original.files.some(old => old.id === file.id && old.relative_path === file.relative_path && old.size === file.size))
})
const keepEdits = () => {
  if (!canKeepEdits.value || !editConflict.value?.latest) return
  editingRequest.value = editConflict.value.latest
  editConflict.value = undefined
}
const removedExistingFileIds = ref<number[]>([])
const currentPath = ref('/')
const createNewFolder = ref(false)
const newFolderName = ref('')
const submitError = ref('')
const { busy: submitting, stage, progress, start, onUploadProgress } = useUploadProgress()
const { maxFileCount } = props.limits
const keptExistingFiles = computed(() => editingRequest.value.files.filter(file => !removedExistingFileIds.value.includes(file.id)))
const keptExistingFileCount = computed(() => keptExistingFiles.value.length)
const {
  files: selectedFiles, error: fileError, totalSize: addedSize, acceptExtensions,
  chooseFiles, handleFileInput, remove: removeFile, clear: clearFiles,
} = useUploadFiles(props.limits, {
  disabled: () => submitting.value || !!editConflict.value,
  retainedPaths: () => keptExistingFiles.value.map(file => file.relative_path),
})

let editRequestId: string | undefined
const editUnconfirmed = ref(false)
watch([editingRequest, selectedFiles, removedExistingFileIds, currentPath, createNewFolder, () => newFolderName.value.trim()],
  () => {
    editRequestId = undefined
    editUnconfirmed.value = false
  }, { flush: 'sync' })
const target = computed(() => uploadTarget(currentPath.value, createNewFolder.value, newFolderName.value))
const finalTargetPath = computed(() => target.value.path)
const resultFileCount = computed(() => keptExistingFileCount.value + selectedFiles.value.length)
const totalSize = computed(() =>
  keptExistingFiles.value.reduce((total, file) => total + file.size, 0)
  + addedSize.value,
)
const availableQuota = computed(() => props.quotaRemaining + editingRequest.value.total_size)
const directoryChanged = computed(() =>
  editingRequest.value.target_path !== finalTargetPath.value
  || editingRequest.value.creates_new_folder !== createNewFolder.value,
)
const changed = computed(() => directoryChanged.value || selectedFiles.value.length > 0 || removedExistingFileIds.value.length > 0)
const canSaveEdit = computed(() => !submitting.value && !props.creating && !editConflict.value
  && props.configState === 'ready' && (changed.value || editingRequest.value.status === 'rejected')
  && resultFileCount.value > 0 && resultFileCount.value <= maxFileCount.value
  && !target.value.invalidName && !target.value.rootBlocked
  && totalSize.value <= availableQuota.value)
const submitButtonText = computed(() => {
  if (!submitting.value) return '保存修改'
  if (stage.value === 'checking') return '正在核对保存结果…'
  if (stage.value === 'confirming') return '文件已上传，正在保存修改…'
  return `正在上传 ${progress.value}%`
})

const totalSizeDisplay = computed(() => formatBytes(totalSize.value))

let discardDecision: Promise<boolean> | undefined
const canLeaveEdit = () => {
  if (submitting.value) return false
  const original = editingRequest.value
  if (!changed.value) return true
  discardDecision ??= dialog.confirm({
    title: '放弃投稿修改？',
    description: '关闭后，本次选择的文件、删除标记和目录修改将丢失。',
    confirmText: '放弃修改',
    cancelText: '继续编辑',
    destructive: true,
  }).then(accepted => accepted && isCurrent() && editingRequest.value === original && !submitting.value)
    .finally(() => { discardDecision = undefined })
  return discardDecision
}
const closeEditDialog = async () => {
  if (await canLeaveEdit() && isCurrent()) emit('close')
}
const warnUnsavedEdit = (event: BeforeUnloadEvent) => {
  if (!changed.value) return
  event.preventDefault()
  event.returnValue = true
}
if (inject(matchedRouteKey, undefined)?.value) onBeforeRouteLeave(canLeaveEdit)
onMounted(() => window.addEventListener('beforeunload', warnUnsavedEdit))
onBeforeUnmount(() => {
  active = false
  window.removeEventListener('beforeunload', warnUnsavedEdit)
})

function loadRecord(record: ResourceUploadRequest) {
  editConflict.value = undefined
  editingRequest.value = record
  removedExistingFileIds.value = []
  clearFiles()
  submitError.value = ''

  if (record.creates_new_folder) {
    const parts = record.target_path.split('/').filter(Boolean)
    newFolderName.value = parts.pop() || ''
    currentPath.value = parts.length ? `/${parts.join('/')}` : '/'
    createNewFolder.value = true
  } else {
    currentPath.value = record.target_path
    createNewFolder.value = false
    newFolderName.value = ''
  }
}
loadRecord(props.record)

const toggleExistingFileRemoval = (fileId: number) => {
  if (submitting.value || editConflict.value) return
  if (removedExistingFileIds.value.includes(fileId)) {
    const original = editingRequest.value.files.find(file => file.id === fileId)
    if (!original) return
    const conflict = selectedFiles.value.find(item => conflictingPath(item.relativePath, original.relative_path))
    if (conflict) {
      fileError.value = `请先移除与原文件路径冲突的新增文件「${conflict.relativePath}」，再撤销删除。`
      return
    }
    if (keptExistingFileCount.value + selectedFiles.value.length >= maxFileCount.value) {
      fileError.value = `每次最多保留和上传 ${maxFileCount.value} 个文件`
      return
    }
    removedExistingFileIds.value = removedExistingFileIds.value.filter(id => id !== fileId)
  } else {
    removedExistingFileIds.value = [...removedExistingFileIds.value, fileId]
  }
  fileError.value = ''
}

const checkEditConflict = async (id: number) => {
  const original = editingRequest.value
  const records = await props.loadHistory()
  if (isCurrent() && editingRequest.value === original) {
    editConflict.value = { latest: records?.find(record => record.id === id), failed: !records }
    // Approval of the last pending upload stops polling and releases quota.
    emit('refresh')
  }
}

const recoverEdit = async (requestId: number, token: string) => {
  // The version alone cannot distinguish this edit from another window's.
  stage.value = 'checking'
  const response = await api.get({
    url: '/api/upload/request/', query: { edit_request_id: token },
  }).catch(() => undefined)
  if (!isCurrent() || editRequestId !== token) return
  const receipt = response?.status === 200 ? response.content?.confirmed_edit : undefined
  if (receipt?.edit_request_id === token && receipt.upload_request_id === requestId) {
    const latest = response?.content.upload_requests?.find(row => row.id === requestId)
    if (latest && latest.revision >= receipt.revision) {
      emit('saved', latest)
      return
    }
  }
  editUnconfirmed.value = true
}

// A committed edit may have used the last free bytes. A read-only check
// must remain available even when the quota now blocks a second upload.
const recheckEdit = async () => {
  if (!editRequestId || !editUnconfirmed.value || submitting.value || props.creating || !isCurrent()) return
  try {
    await recoverEdit(editingRequest.value.id, editRequestId)
  } finally {
    stage.value = 'idle'
  }
}

const saveEdit = async () => {
  if (!canSaveEdit.value || !isCurrent()) return
  submitError.value = ''
  const requestId = editingRequest.value.id
  editRequestId ??= createUploadRequestId()
  const token = editRequestId
  if (!token) {
    submitError.value = '请升级或更换浏览器后重试。'
    return
  }
  const formData = uploadFormData({
    editRequestId: token, existing: editingRequest.value, removeIds: removedExistingFileIds.value,
  }, target.value, selectedFiles.value)
  start()
  try {
    const response = await api.put({
      url: '/api/upload/request/:requestId/',
      params: { requestId },
      query: formData,
      onUploadProgress,
    })
    if (!isCurrent() || token !== editRequestId) return
    if (response.status >= 500 || (response.status === 200 && response.content?.upload_request?.id !== requestId)) {
      await recoverEdit(requestId, token)
      return
    }
    if (response.status !== 200) {
      if (response.status === 409) {
        editUnconfirmed.value = false
        await checkEditConflict(requestId)
        return
      }
      submitError.value = getErrorMessage(response.errors, '保存失败，请检查文件和目录后重试')
      return
    }

    emit('saved', response.content.upload_request)
  } catch {
    if (isCurrent() && token === editRequestId) await recoverEdit(requestId, token)
  } finally {
    stage.value = 'idle'
  }
}
</script>
