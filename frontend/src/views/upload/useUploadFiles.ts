import { computed, onBeforeUnmount, ref, shallowRef, useTemplateRef, watch, type Ref } from 'vue'
import { scanUploadDrop } from './scanUploadDrop'

export interface SelectedFile {
  id: string
  file: File
  relativePath: string
}

export interface UploadLimits {
  maxFileCount: Ref<number>
  maxFileSize: Ref<number>
  allowedExtensions: Ref<Set<string>>
}

export function formatBytes(bytes: number) {
  if (!bytes) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB']
  const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
  return (bytes / 1024 ** index).toFixed(index === 0 ? 0 : 1) + ' ' + units[index]
}

export function getExtension(name: string) {
  const lastDot = name.lastIndexOf('.')
  return lastDot >= 0 ? name.slice(lastDot).toLowerCase() : ''
}

// Match the publication rules for duplicate names, parent files and differently
// spelled copies of the same directory. Exact shared directories are allowed.
const folded = (part: string) => part.normalize('NFC').toLowerCase().replaceAll('ß', 'ss').replaceAll('ς', 'σ')
export function conflictingPath(a: string, b: string) {
  const left = a.split('/')
  const right = b.split('/')
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    if (left[i] !== right[i]) return folded(left[i]) === folded(right[i])
  }
  return true
}

export function uploadTarget(path: string, create: boolean, input: string) {
  const name = create ? input.trim() : ''
  return {
    parent: path,
    name,
    path: name ? (path === '/' ? '' : path) + '/' + name : path,
    invalidName: create && (!name || name === '.' || name === '..' || /[\\/]/.test(name)),
    rootBlocked: path === '/' && !name,
  }
}

export function useUploadFiles(limits: UploadLimits, options: {
  disabled: () => boolean
  retainedPaths?: () => string[]
  onAdded?: () => void
}) {
  const files = shallowRef<SelectedFile[]>([])
  const error = ref('')
  const fileInput = useTemplateRef<HTMLInputElement>('fileInput')
  const folderInput = useTemplateRef<HTMLInputElement>('folderInput')
  const acceptExtensions = computed(() => [...limits.allowedExtensions.value].join(','))
  const totalSize = computed(() => files.value.reduce((sum, item) => sum + item.file.size, 0))
  const scan = shallowRef<AbortController>()
  const scanning = computed(() => !!scan.value)
  const locked = computed(() => scanning.value || options.disabled())

  // Stage changes locally. A cancelled scan or a fully rejected selection must
  // leave the current draft and its idempotency key untouched.
  function startBatch() {
    const paths = [...(options.retainedPaths?.() ?? []), ...files.value.map(item => item.relativePath)]
    const additions: SelectedFile[] = []
    const rejected: string[] = []
    let rejectedCount = 0
    let unreadableCount = 0
    let unreadablePath = ''
    let limited = false
    const reject = (reason: string) => {
      if (++rejectedCount <= 2) rejected.push(reason)
    }
    return {
      get remaining() { return Math.max(0, limits.maxFileCount.value - paths.length) },
      limitReached() { limited = true },
      unreadable(path: string) {
        unreadableCount++
        unreadablePath ||= path
      },
      add(file: File, path = file.webkitRelativePath || file.name) {
        const relativePath = path.replaceAll('\\', '/').replace(/^\/+/, '')
        if (file.size > limits.maxFileSize.value) return reject(`${relativePath} 超过 ${formatBytes(limits.maxFileSize.value)}`)
        if (!limits.allowedExtensions.value.has(getExtension(file.name))) return reject(`${relativePath} 的格式暂不支持`)
        if (paths.some(existing => conflictingPath(existing, relativePath))) return reject(`${relativePath} 已经在${options.retainedPaths ? '投稿中' : '列表中'}`)
        paths.push(relativePath)
        additions.push({ id: relativePath, file, relativePath })
      },
      commit() {
        if (rejectedCount > rejected.length) rejected.push(`另有 ${rejectedCount - rejected.length} 个文件未添加`)
        if (unreadableCount) rejected.push(`读取失败：${unreadablePath}${unreadableCount > 1 ? ` 等 ${unreadableCount} 项` : ''}`)
        if (limited) rejected.push(`每次最多${options.retainedPaths ? '保留和上传' : '选择'} ${limits.maxFileCount.value} 个文件，达到上限后未继续扫描`)
        error.value = rejected.join('；')
        if (!additions.length) return
        files.value = [...files.value, ...additions]
        options.onAdded?.()
      },
    }
  }

  function chooseFiles(folder = false) {
    if (!locked.value) (folder ? folderInput : fileInput).value?.click()
  }

  function handleFileInput(event: Event) {
    const input = event.target as HTMLInputElement
    if (!locked.value) {
      const batch = startBatch()
      for (const file of input.files ?? []) {
        if (!batch.remaining) { batch.limitReached(); break }
        batch.add(file)
      }
      batch.commit()
    }
    input.value = ''
  }

  function cancelScan() {
    scan.value?.abort()
    scan.value = undefined
  }
  onBeforeUnmount(cancelScan)

  // A quota refresh also replaces the extension Set, even when its contents are unchanged.
  watch([limits.maxFileCount, limits.maxFileSize, () => JSON.stringify([...limits.allowedExtensions.value].sort())], () => {
    if (!scanning.value) return
    cancelScan()
    error.value = '上传限制已更新，本次扫描已取消，请重新选择文件。'
  }, { flush: 'sync' })

  async function handleDrop(event: DragEvent) {
    if (locked.value || !event.dataTransfer) return
    const controller = new AbortController()
    scan.value = controller
    const batch = startBatch()
    try {
      await scanUploadDrop(event.dataTransfer, batch, controller.signal)
      if (controller.signal.aborted || options.disabled()) return
      scan.value = undefined
      batch.commit()
    } catch {
      if (!controller.signal.aborted) error.value = '无法读取拖放内容，请使用选择文件或选择文件夹按钮重试。'
    } finally {
      if (scan.value === controller) scan.value = undefined
    }
  }

  function clear() {
    cancelScan()
    files.value = []
    error.value = ''
  }

  function remove(id: string) {
    if (locked.value) return
    files.value = files.value.filter(item => item.id !== id)
    error.value = ''
  }

  return {
    files, error, totalSize, acceptExtensions, locked, chooseFiles, handleFileInput, clear, remove,
    scanning, cancelScan, handleDrop,
  }
}
