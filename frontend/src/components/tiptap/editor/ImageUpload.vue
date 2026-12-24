<template>
  <ShadcnFormDialog :show="true" title="上传图片" :suspended="confirmingClose" max-width="max-w-[480px]" @close="confirmClose">
    <div class="space-y-5">
      <div
        class="relative cursor-pointer rounded-lg border border-dashed p-6 text-center outline-none transition-colors focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 sm:p-8"
        :class="isDragging ? 'border-zinc-950 bg-zinc-100' : 'border-zinc-300 bg-zinc-50 hover:bg-zinc-100'"
        role="button"
        tabindex="0"
        aria-label="选择要上传的图片"
        :aria-disabled="loading || isPreparing"
        @dragover.prevent="isDragging = !loading && !isPreparing"
        @dragleave.prevent="isDragging = false"
        @drop.prevent="handleDrop"
        @paste="handlePaste"
        @click="openFilePicker"
        @keydown.enter.prevent="openFilePicker"
        @keydown.space.prevent="openFilePicker"
      >
        <div v-if="!selectedFile" class="space-y-3">
          <CloudUpload class="mx-auto h-10 w-10 text-zinc-400" aria-hidden="true" />
          <p class="text-sm font-medium text-zinc-950">{{ isDragging ? '松开以上传图片' : '拖放图片到此处，或点击选择' }}</p>
          <p class="text-xs leading-5 text-zinc-500">支持 JPEG、PNG、WebP、GIF 和 BMP，最大 100 MB。大图会自动压缩，GIF 和动图请控制在 1600 万像素和 25 MB 以内。</p>
          <p v-if="isPreparing" class="text-xs text-zinc-500" role="status">正在处理图片，请稍候…</p>
        </div>
        <div v-else class="flex flex-col items-center">
          <img :src="previewUrl" alt="预览图片" class="mb-4 max-h-48 max-w-full rounded-md border border-zinc-200" />
          <span class="break-all text-sm text-zinc-700">{{ selectedFile.name }}</span>
          <button type="button" :disabled="loading || isPreparing" @click.stop="clearSelection"
            class="mt-3 rounded-md border border-zinc-200 bg-white px-3 py-1.5 text-xs font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50">
            重新选择
          </button>
        </div>
        <input ref="fileInput" type="file" :disabled="loading || isPreparing" @change="handleFileUpload" :accept="editorImageTypes.join(',')" class="hidden" />
      </div>
      <div v-if="loading || progress > 0" class="space-y-2" role="status" aria-live="polite">
        <div class="flex items-center justify-between text-xs text-zinc-500">
          <span>{{ loading ? '正在上传图片' : '上传进度' }}</span>
          <span>{{ Math.round(progress) }}%</span>
        </div>
        <div class="h-2 overflow-hidden rounded-full bg-zinc-100" role="progressbar" aria-label="图片上传进度" :aria-valuenow="progress" aria-valuemin="0" aria-valuemax="100">
          <div class="h-full rounded-full bg-zinc-950 transition-all duration-300" :style="{ width: progress + '%' }"></div>
        </div>
      </div>
    </div>
    <template #footer>
      <button type="button" :disabled="confirmingClose" @click="confirmClose"
        class="inline-flex h-10 items-center justify-center rounded-md border border-zinc-200 bg-white px-4 text-sm font-medium text-zinc-950 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:opacity-50">
        取消
      </button>
      <button type="button" @click="submitImage" :disabled="!selectedFile || loading || isPreparing || confirmingClose"
        class="inline-flex h-10 items-center justify-center gap-2 rounded-md bg-zinc-950 px-4 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:pointer-events-none disabled:opacity-50">
        <Loader2 v-if="loading || isPreparing" class="h-4 w-4 animate-spin" aria-hidden="true" />
        {{ loading ? '上传中…' : isPreparing ? '处理中…' : '上传' }}
      </button>
    </template>
  </ShadcnFormDialog>
</template>
<script setup lang="ts">
import { onBeforeUnmount, ref, useTemplateRef } from 'vue'
import { CloudUpload, Loader2 } from 'lucide-vue-next'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import ShadcnFormDialog from '@/components/common/ShadcnFormDialog.vue'
import { useFileUpload } from '@/lib/fileUploads'
import { editorImageTypes, prepareEditorImage } from './editorImage'

const {
  loading,
  succeed,
  imageUrl: uploadedImageUrl,
  uploadFile,
  progress,
  errors,
} = useFileUpload('img')

const dialog = useShadcnDialog()
const messageAPI = useShadcnToast()
const confirmingClose = ref(false)
let mounted = true
const selectedFile = ref<File | null>(null)
const previewUrl = ref('')
const isDragging = ref(false)
const isPreparing = ref(false)
const fileInput = useTemplateRef<HTMLInputElement>('fileInput')
const openFilePicker = () => { if (!loading.value && !isPreparing.value) fileInput.value?.click() }

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'upload', url: string): void
}>()

const closeModal = () => emit('close')

const releasePreviewUrl = () => {
  if (previewUrl.value) URL.revokeObjectURL(previewUrl.value)
  previewUrl.value = ''
}

const clearSelection = () => {
  selectedFile.value = null
  releasePreviewUrl()
}

onBeforeUnmount(() => { mounted = false; releasePreviewUrl() })

const handleFileUpload = (event: Event) => {
  const target = event.target as HTMLInputElement
  const file = target.files?.[0]
  target.value = ''
  if (file) setSelectedFile(file)
}

const handleDrop = (event: DragEvent) => {
  isDragging.value = false
  const file = event.dataTransfer?.files[0]
  if (file) setSelectedFile(file)
}

const handlePaste = (event: ClipboardEvent) => {
  const file = event.clipboardData?.files[0]
  if (file) {
    event.preventDefault()
    setSelectedFile(file)
  }
}

const setSelectedFile = async (file: File) => {
  if (loading.value || isPreparing.value) return
  isPreparing.value = true
  clearSelection()
  try {
    const prepared = await prepareEditorImage(file)
    if (!mounted) return
    if ('error' in prepared) {
      messageAPI.error(prepared.error)
      return
    }
    selectedFile.value = prepared.file
    previewUrl.value = URL.createObjectURL(prepared.file)
  } finally {
    isPreparing.value = false
  }
}

const submitImage = async () => {
  const file = selectedFile.value
  if (!file || loading.value || isPreparing.value || confirmingClose.value) return
  await uploadFile(file)
  if (!mounted) return
  if (succeed.value) {
    emit('upload', uploadedImageUrl.value)
    closeModal()
  } else {
    messageAPI.error(errors.value.join(', '))
  }
}

const confirmClose = async () => {
  if (confirmingClose.value) return
  if (loading.value) {
    confirmingClose.value = true
    try {
      const confirmed = await dialog.confirm({
        title: '确认取消',
        description: '正在上传图片，确定要关闭窗口吗？关闭后将不会把图片插入编辑器。',
        confirmText: '关闭窗口',
        cancelText: '继续上传',
      })
      if (confirmed && mounted) closeModal()
    } finally {
      confirmingClose.value = false
    }
  } else {
    closeModal()
  }
}
</script>
