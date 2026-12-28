import { makeZip } from 'client-zip'
import type { TransferGrant, TransferTrigger } from '@/types/api/resourceAccess'
import { fileBytes, type Authorize, type DownloadFile, type TransferEvent } from './resourceTransfer'

export type DownloadJob = { files: DownloadFile[]; zip: boolean }
export type Progress = { index: number; received: number; totalReceived: number }
export type WorkerRequest =
  | { type: 'start'; job: DownloadJob }
  | { type: 'cancel' }
  | { type: 'grant'; id: number; data?: TransferGrant; error?: string; changed?: boolean; throttled?: boolean }
export type WorkerReply =
  | ({ type: 'authorize'; id: number; index: number; resume?: string } & TransferTrigger)
  | TransferEvent
  | { type: 'progress'; data: Progress }
  | { type: 'ready'; blob: Blob; temporary?: string }
  | { type: 'failed'; error: string; changed?: boolean; index?: number }
  | { type: 'cancelled' | 'native' }

export const temporaryDirectory = 'resource-downloads'

export async function* downloadBytes(
  job: DownloadJob, authorize: Authorize, progress: (value: Progress) => void, signal: AbortSignal,
  notify?: (event: TransferEvent) => void,
) {
  let totalReceived = 0
  async function* contents(index: number) {
    signal.throwIfAborted()
    const file = job.files[index]
    let received = 0
    let lastUpdate = -Infinity
    progress({ index, received, totalReceived })
    const grant = await authorize(index)
    const resume = (proof: string, trigger?: TransferTrigger) =>
      trigger ? authorize(index, proof, trigger) : authorize(index, proof)
    for await (const chunk of fileBytes(grant, resume, signal, notify, file)) {
      yield chunk
      received += chunk.length
      totalReceived += chunk.length
      if (received === file.size || performance.now() - lastUpdate > 100) {
        progress({ index, received, totalReceived })
        lastUpdate = performance.now()
      }
    }
  }

  if (!job.zip) {
    yield* contents(0)
    return
  }
  const entries = job.files.map((file, index) => {
    const name = file.path.replace(/^\//, '')
    if (/[\\:\0]/.test(name) || name.split('/').some(part => !part || part === '.' || part === '..')) {
      throw new Error('文件路径无法打包，请单独下载。')
    }
    return {
      name, size: file.size, lastModified: file.modified_at ? new Date(file.modified_at) : undefined,
      input: contents(index),
    }
  })
  const reader = makeZip(entries, { compress: false }).getReader()
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      yield value
    }
  } finally {
    await reader.cancel().catch(() => {})
  }
}
