import { computed, onBeforeUnmount, reactive, watch, type Ref } from 'vue'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { api } from '@/lib/requests'
import type { ResourceEntry } from './resourceBrowser'
import type { ArchiveConfig } from '@/types/api/resourceArchives'
import { temporaryDirectory, type DownloadJob, type WorkerReply, type WorkerRequest } from './resourceDownload'

type Output = Extract<WorkerReply, { type: 'ready' }>

async function removeTemporary(name?: string) {
  if (!name) return
  try {
    const root = await navigator.storage.getDirectory()
    const dir = await root.getDirectoryHandle(temporaryDirectory)
    await dir.removeEntry(name)
  } catch { /* The next job also prunes old files. */ }
}

function saveLink(url: string, name: string) {
  const link = document.createElement('a')
  link.href = url
  link.download = name
  document.body.appendChild(link)
  link.click()
  link.remove()
}

export function useResourceArchives(entries: Ref<ResourceEntry[]>, context: Ref<string>) {
  const selectionMessages = useShadcnToast()
  const state = reactive({
    selecting: false, panel: false, selected: [] as ResourceEntry[], config: null as ArchiveConfig | null,
    error: '', changedPath: '', busy: false, relayed: false, showIpNotice: false, ready: false, saved: false, zip: true, filename: '',
    files: [] as DownloadJob['files'], progress: { index: 0, received: 0, totalReceived: 0 },
  })
  let job: DownloadJob
  let current: AbortController | undefined
  let output: Output | undefined
  const totalBytes = computed(() => state.files.reduce((sum, file) => sum + file.size, 0))
  const selectedBytes = computed(() => state.selected.reduce((sum, file) => sum + (file.size || 0), 0))
  const pageFiles = computed(() => entries.value.filter(e => e.type === 'file'))
  const pageSelected = computed(() => pageFiles.value.length > 0 && pageFiles.value.every(e => state.selected.some(s => s.path === e.path)))
  const pagePartiallySelected = computed(() => !pageSelected.value && pageFiles.value.some(e => state.selected.some(s => s.path === e.path)))
  function fail(error: unknown) { state.error = error instanceof Error ? error.message : '请求失败，请稍后重试。' }
  async function loadConfig() {
    if (state.config) return
    const response = await api.get({ url: '/api/resources/archives/config/' })
    if (response.status !== 200) throw new Error(response.errors?.[0]?.err_msg || '批量打包暂时不可用。')
    state.config = response.content
  }
  async function startSelection() {
    state.error = ''
    try { await loadConfig(); state.selecting = true } catch (error) { fail(error) }
  }
  function allowed(files: ResourceEntry[]) {
    const cfg = state.config
    if (!cfg) return false
    if (files.length > cfg.max_files || files.reduce((sum, f) => sum + (f.size || 0), 0) > cfg.max_bytes) {
      selectionMessages.warning(`每次最多 ${cfg.max_files} 个文件、${cfg.max_bytes / 1024 ** 2} MiB，请分批选择。`, { duration: 4000 })
      return false
    }
    return true
  }
  function toggle(file: ResourceEntry) {
    if (file.type !== 'file' || state.busy) return
    state.error = ''
    const existing = state.selected.some(e => e.path === file.path)
    const next = existing ? state.selected.filter(e => e.path !== file.path) : [...state.selected, file]
    if (allowed(next)) state.selected = next
  }
  function selectPage() {
    if (state.busy) return
    state.error = ''
    const paths = new Set(pageFiles.value.map(e => e.path))
    const next = pageSelected.value ? state.selected.filter(e => !paths.has(e.path))
      : [...state.selected.filter(e => !paths.has(e.path)), ...pageFiles.value]
    if (allowed(next)) state.selected = next
  }

  // Search responses are paginated. Only a complete directory can establish
  // that an absent selection has been removed.
  function reconcile(listing: ResourceEntry[], complete: boolean) {
    if (!state.selected.length) return
    const byPath = new Map(listing.map(entry => [entry.path, entry]))
    const stale: string[] = []
    state.selected = state.selected.filter(old => {
      const entry = byPath.get(old.path)
      if (entry ? entry.type === 'file' && entry.size === old.size && entry.modified_at === old.modified_at : !complete) return true
      stale.push(old.path)
      return false
    })
    if (stale.length) selectionMessages.warning(`已取消选择 ${stale.length} 个变更或移走的文件，请重新核对：${stale.slice(0, 3).join('、')}${stale.length > 3 ? '…' : ''}`)
  }

  function cancel() {
    current?.abort()
    current = undefined
    state.busy = false
    if (output) {
      const name = output.temporary
      // The browser may still be copying an OPFS-backed Blob after a save click.
      if (state.saved) setTimeout(() => void removeTemporary(name), 60_000)
      else void removeTemporary(name)
      output = undefined
    }
    state.ready = false
  }

  function save() {
    if (!output) return
    const url = URL.createObjectURL(output.blob)
    saveLink(url, state.filename)
    state.saved = true
    setTimeout(() => URL.revokeObjectURL(url), 60_000)
  }

  async function nativeDownload(signal: AbortSignal) {
    try {
      if (job.zip) throw new Error('当前浏览器不支持打包，请单独下载或换用系统浏览器。')
      const response = await api.post({
        url: '/api/resources/file/authorize/', query: { path: job.files[0].path }, options: { signal },
      })
      if (signal.aborted) return
      if (response.status !== 200) throw new Error(response.errors?.[0]?.err_msg || '下载授权失败，请重试。')
      saveLink(response.content.url, state.filename)
      state.saved = true
    } catch (error) {
      if (!signal.aborted) fail(error)
    } finally {
      if (!signal.aborted) state.busy = false
    }
  }

  function start(task: DownloadJob) {
    if (state.busy || !task.files.length) return
    cancel()
    job = task
    const controller = new AbortController()
    current = controller
    const { signal } = controller
    Object.assign(state, {
      zip: task.zip, files: task.files, filename: task.zip ? '资料包.zip' : task.files[0].name,
      error: '', changedPath: '', panel: true, busy: true, relayed: false, showIpNotice: false, saved: false,
      progress: { index: 0, received: 0, totalReceived: 0 },
    })
    if (typeof ReadableStream === 'undefined' || typeof Response === 'undefined' ||
        !('body' in Response.prototype) || !signal.throwIfAborted) {
      void nativeDownload(signal)
      return
    }
    let worker: Worker
    try {
      worker = new Worker(new URL('./resourceDownload.worker.ts', import.meta.url), { type: 'module' })
    } catch {
      void nativeDownload(signal)
      return
    }
    const send = (message: WorkerRequest) => worker.postMessage(message)
    const stop = () => send({ type: 'cancel' })
    signal.addEventListener('abort', stop, { once: true })
    function finish() {
      signal.removeEventListener('abort', stop)
      worker.terminate()
    }
    worker.onerror = () => {
      finish()
      if (!signal.aborted) void nativeDownload(signal)
    }
    worker.onmessage = async ({ data }: MessageEvent<WorkerReply>) => {
      if (data.type === 'report') {
        // Reports may arrive after cancellation. Keep them independent of the job's signal.
        void api.post({
          url: '/api/resources/file/report/', query: data.data, background: true,
          options: { keepalive: true, referrerPolicy: 'origin', redirect: 'error' },
        }).catch(() => {})
        return
      }
      if (data.type === 'relayed') {
        if (!signal.aborted) state.relayed = true
        return
      }
      if (data.type === 'authorize') {
        if (signal.aborted) return
        const { id, index, resume, refresh, stats_token, reason, trigger_at, trigger_ms } = data
        try {
          const response = await api.post({
            url: '/api/resources/file/transfer/',
            query: { path: task.files[index].path, resume, refresh, stats_token, reason, trigger_at, trigger_ms },
            options: { signal },
          })
          if (signal.aborted) return
          if (response.status === 200 && response.content?.stats_token) state.showIpNotice = true
          send(response.status === 200
            ? { type: 'grant', id, data: response.content }
            : { type: 'grant', id, error: response.errors?.[0]?.err_msg || '无法读取资料，请刷新后重试。' })
        } catch {
          if (!signal.aborted) send({ type: 'grant', id, error: '无法连接网站，请稍后重试。' })
        }
        return
      }
      if (data.type === 'progress') {
        if (!signal.aborted) state.progress = data.data
        return
      }
      finish()
      if (signal.aborted) {
        if (data.type === 'ready') void removeTemporary(data.temporary)
        return
      }
      if (data.type === 'native') return nativeDownload(signal)
      // The direct stream may finish before a pending takeover request.
      controller.abort()
      state.busy = false
      if (data.type === 'ready') {
        output = data
        state.ready = true
      } else if (data.type === 'failed') {
        if (data.changed) {
          state.changedPath = task.files[state.progress.index].path
          state.selected = state.selected.filter(entry => entry.path !== state.changedPath)
        }
        state.error = state.changedPath ? `${state.changedPath} 已更新，请刷新后重新选择。` : data.error
      }
    }
    send({ type: 'start', job: task })
  }

  function submit(single?: ResourceEntry) {
    const files = single ? [single] : state.selected
    if (!single && !allowed(files)) return
    start({
      zip: !single,
      files: files.map(({ path, name, size, modified_at }) => ({ path, name, size: size ?? 0, modified_at })),
    })
  }

  watch(context, () => { state.selected = []; if (!state.panel) state.error = '' })
  watch(() => state.panel, open => { if (!open) { cancel(); state.error = '' } }, { flush: 'sync' })
  onBeforeUnmount(cancel)
  return reactive({ state, selectedBytes, pageSelected, pagePartiallySelected, totalBytes,
    startSelection, toggle, selectPage, reconcile, submit, cancel, save, retry: () => { if (!state.changedPath) start(job) } })
}
export type ArchiveController = ReturnType<typeof useResourceArchives>
