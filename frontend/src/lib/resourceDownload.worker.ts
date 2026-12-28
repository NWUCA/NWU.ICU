/// <reference lib="webworker" />
/// <reference lib="webworker.asynciterable" />
import { downloadBytes, temporaryDirectory, type DownloadJob, type Progress, type WorkerReply, type WorkerRequest } from './resourceDownload'
import type { TransferGrant, TransferReport, TransferTrigger } from '@/types/api/resourceAccess'
import { ResourceChanged, TransferThrottled, type TransferEvent } from './resourceTransfer'

const worker = self as unknown as DedicatedWorkerGlobalScope
const send = (message: WorkerReply) => worker.postMessage(message)
const controller = new AbortController()
const { signal } = controller
const memoryLimit = 32 * 1024 ** 2
let requestId = 0
const grants = new Map<number, { index: number; resolve: (g: TransferGrant) => void; reject: (e: Error) => void }>()

class ChangedGrant extends ResourceChanged {
  constructor(readonly index: number) { super() }
}

// Keep cookies, CSRF and any interactive verification in the page.
function authorize(index: number, resume?: string, trigger?: TransferTrigger) {
  signal.throwIfAborted()
  return new Promise<TransferGrant>((resolve, reject) => {
    const id = ++requestId
    grants.set(id, { index, resolve, reject })
    send({ type: 'authorize', id, index, resume, ...trigger })
  })
}

async function openTemporary(bytes: number) {
  let directory: FileSystemDirectoryHandle | undefined
  if (!crypto.randomUUID || !navigator.storage?.getDirectory) return
  const name = `${Date.now()}-${crypto.randomUUID()}.part`
  try {
    const root = await navigator.storage.getDirectory()
    directory = await root.getDirectoryHandle(temporaryDirectory, { create: true })
    // Clean up interrupted tabs without touching concurrent downloads.
    for await (const key of directory.keys()) {
      if (/^\d+-[\da-f-]+\.part$/.test(key) && Number(key.split('-')[0]) < Date.now() - 86_400_000) {
        await directory.removeEntry(key).catch(() => {})
      }
    }
    const estimate = await navigator.storage.estimate?.().catch(() => undefined)
    if (estimate?.quota && estimate.quota - (estimate.usage ?? 0) < bytes + 1024 ** 2) return
    const file = await directory.getFileHandle(name, { create: true })
    const handle = await file.createSyncAccessHandle()
    return { directory, file, handle, name }
  } catch {
    await directory?.removeEntry(name).catch(() => {})
  }
}

async function run(job: DownloadJob) {
  const bytes = job.files.reduce((sum, f) => sum + f.size, 0)
  const temp = await openTemporary(bytes)
  let closed = false
  let exported = false
  // A completed input stream can still fail at flush or getFile(). Hold at
  // most one terminal report until the next ZIP member or the final write.
  let pending: TransferReport | undefined
  let writing = false
  function report() {
    if (!pending) return
    if (writing && !signal.aborted) {
      pending.status = 'failed'
      pending.diagnostics = [...(pending.diagnostics ?? []), 'local_write_failed']
    }
    send({ type: 'report', data: pending })
    pending = undefined
  }
  function notify(event: TransferEvent) {
    if (event.type === 'report' && event.data.status !== 'progress') pending = event.data
    else send(event)
  }
  try {
    signal.throwIfAborted()
    if (!temp && bytes > memoryLimit) {
      if (!job.zip) return send({ type: 'native' })
      throw new Error('浏览器临时空间不足或不可用，请分批打包或单独下载。')
    }
    const chunks: Uint8Array<ArrayBuffer>[] = []
    const progress = (data: Progress) => {
      if (data.received === 0) report()
      send({ type: 'progress', data })
    }
    let written = 0
    for await (const chunk of downloadBytes(job, authorize, progress, signal, notify)) {
      signal.throwIfAborted()
      writing = true
      if (!temp) chunks.push(chunk.slice())
      else {
        for (let offset = 0; offset < chunk.length;) {
          const size = temp.handle.write(chunk.subarray(offset), { at: written })
          if (!size) throw new Error('无法写入临时文件，请检查剩余存储空间。')
          written += size
          offset += size
        }
      }
      writing = false
    }
    writing = true
    let blob: Blob
    if (temp) {
      temp.handle.flush()
      temp.handle.close()
      closed = true
      blob = await temp.file.getFile()
      if (blob.size !== written) throw new Error('临时文件写入不完整，请重试。')
    } else {
      blob = new Blob(chunks)
    }
    writing = false
    signal.throwIfAborted()
    report()
    send({ type: 'ready', blob, temporary: temp?.name })
    exported = true
  } finally {
    report()
    if (temp && !exported) {
      if (!closed) temp.handle.close()
      await temp.directory.removeEntry(temp.name).catch(() => {})
    }
  }
}

worker.onmessage = ({ data }: MessageEvent<WorkerRequest>) => {
  if (data.type === 'start') {
    run(data.job).catch(error => {
      if (signal.aborted) return send({ type: 'cancelled' })
      controller.abort()
      if (error instanceof ResourceChanged) return send({
        type: 'failed', error: error.message, changed: true,
        index: error instanceof ChangedGrant ? error.index : undefined,
      })
      const message = error instanceof Error && (error.constructor === Error || error instanceof TransferThrottled)
        ? error.message : '下载中断，请检查网络和剩余存储空间后重试。'
      send({ type: 'failed', error: message })
    })
  } else if (data.type === 'cancel') {
    controller.abort()
    for (const grant of grants.values()) grant.reject(signal.reason)
    grants.clear()
  } else {
    const grant = grants.get(data.id)
    grants.delete(data.id)
    if (data.data) grant?.resolve(data.data)
    else if (data.throttled) grant?.reject(new TransferThrottled())
    else if (grant) grant.reject(data.changed ? new ChangedGrant(grant.index) : new Error(data.error || '文件授权失败，请重试。'))
  }
}
