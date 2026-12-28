import { api } from '@/lib/requests'
import { temporaryDirectory, type DownloadJob, type WorkerReply, type WorkerRequest } from './resourceDownload'

// A 404 on a resume request can also mean the relay is no longer available.
export const staleGrant = (status: number, resume?: string) => status === 412 || (status === 404 && !resume)

export async function removeTemporary(name?: string) {
  if (!name) return
  try {
    const root = await navigator.storage.getDirectory()
    const dir = await root.getDirectoryHandle(temporaryDirectory)
    await dir.removeEntry(name)
  } catch { /* The next job also prunes old files. */ }
}

type Update = Exclude<WorkerReply, { type: 'authorize' | 'report' }>

export function supportsResourceTransfer() {
  return typeof Worker !== 'undefined' && typeof ReadableStream !== 'undefined' &&
    typeof Response !== 'undefined' && 'body' in Response.prototype &&
    typeof AbortSignal.prototype.throwIfAborted === 'function'
}

// Both downloads and previews use one worker protocol. Keep verification, cookies
// and reporting on the page, including when a signed URL needs to be refreshed.
export function startResourceTransfer(
  task: DownloadJob, signal: AbortSignal, notify: (data: Update) => void, inline?: true,
) {
  if (!supportsResourceTransfer()) {
    notify({ type: 'native' })
    return
  }
  let worker: Worker
  try {
    worker = new Worker(new URL('./resourceDownload.worker.ts', import.meta.url), { type: 'module' })
  } catch {
    notify({ type: 'native' })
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
    if (!signal.aborted) notify({ type: 'native' })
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
      if (!signal.aborted) notify(data)
      return
    }
    if (data.type === 'authorize') {
      if (signal.aborted) return
      const { id, index, resume, refresh, stats_token, reason, trigger_at, trigger_ms, window_bytes, window_ms } = data
      const { path, revision } = task.files[index]
      const single = !inline && !task.zip && task.files.length === 1 ? true : undefined
      try {
        const response = await api.post({
          url: '/api/resources/file/transfer/',
          query: {
            path, revision, inline, single, resume, refresh, stats_token, reason,
            trigger_at, trigger_ms, window_bytes, window_ms,
          },
          options: { signal },
        })
        if (signal.aborted) return
        if (staleGrant(response.status, resume)) return send({ type: 'grant', id, changed: true })
        if (response.status === 429) return send({ type: 'grant', id, throttled: true })
        send(response.status === 200
          ? { type: 'grant', id, data: response.content }
          : { type: 'grant', id, error: response.errors?.[0]?.err_msg || '无法读取资料，请刷新后重试。' })
      } catch {
        if (!signal.aborted) send({ type: 'grant', id, error: '无法连接网站，请稍后重试。' })
      }
      return
    }
    if (data.type !== 'progress') finish()
    if (signal.aborted) {
      if (data.type === 'ready') void removeTemporary(data.temporary)
      return
    }
    notify(data)
  }
  send({ type: 'start', job: task })
}
