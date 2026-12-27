import { computed, ref } from 'vue'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'
import type { SelectedFile, uploadTarget } from './useUploadFiles'

export const getErrorMessage = (errors: { err_msg: string }[] | undefined, fallback: string) =>
  errors?.map((error) => error.err_msg).filter(Boolean).join('；') || fallback

export const createUploadRequestId = () => {
  const webCrypto = globalThis.crypto
  if (typeof webCrypto?.randomUUID === 'function') return webCrypto.randomUUID()
  if (typeof webCrypto?.getRandomValues !== 'function') return
  // Older browsers expose getRandomValues without randomUUID. Set UUIDv4 version and variant.
  const bytes = webCrypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6]! & 0x0f) | 0x40
  bytes[8] = (bytes[8]! & 0x3f) | 0x80
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('')
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-')
}

type FormAction =
  | { clientRequestId: string }
  | { editRequestId: string; existing: ResourceUploadRequest; removeIds: number[] }

// Keep the metadata before the file parts and pair every file with its original relative path.
export function uploadFormData(action: FormAction, target: ReturnType<typeof uploadTarget>, files: SelectedFile[]) {
  const data = new FormData()
  if ('editRequestId' in action) {
    data.append('edit_request_id', action.editRequestId)
    data.append('expected_revision', String(action.existing.revision))
    data.append('expected_status', action.existing.status)
  } else {
    data.append('client_request_id', action.clientRequestId)
  }
  data.append('target_path', target.parent)
  if (target.name) data.append('new_folder_name', target.name)
  if ('removeIds' in action) {
    for (const id of action.removeIds) data.append('remove_file_ids', String(id))
  }
  for (const item of files) {
    data.append('files', item.file, item.file.name)
    data.append('relative_paths', item.relativePath)
  }
  return data
}

type UploadStage = 'idle' | 'verifying' | 'uploading' | 'confirming' | 'checking'

export function useUploadProgress() {
  const stage = ref<UploadStage>('idle')
  const progress = ref(0)
  const busy = computed(() => stage.value !== 'idle')
  function start() {
    progress.value = 0
    stage.value = 'uploading'
  }
  function onUploadProgress({ loaded, total }: { loaded: number; total?: number }) {
    if (stage.value !== 'uploading' || !total) return
    progress.value = Math.min(100, Math.round(loaded / total * 100))
    if (loaded >= total) stage.value = 'confirming'
  }
  return { stage, progress, busy, start, onUploadProgress }
}
