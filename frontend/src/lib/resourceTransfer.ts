import type { TransferGrant, TransferReason, TransferReport, TransferTrigger } from '@/types/api/resourceAccess'
import type { ResourceEntry } from './resourceBrowser'

export type DownloadFile = Pick<ResourceEntry, 'name' | 'path' | 'modified_at'> & { size: number }
export type Authorize = (index: number, resume?: string, trigger?: TransferTrigger) => Promise<TransferGrant>
export type TransferEvent = { type: 'relayed' } | { type: 'report'; data: TransferReport }

export const changed = '资料已更新，请刷新页面后重新选择。'
const incomplete = '文件传输中断，请重试。'
const stallMs = 3000
const sampleMs = 5000
const handoffMs = 10_000
const minimumBytes = 500_000 * sampleMs / 1000

function checkGrant(file: DownloadFile, grant: TransferGrant) {
  if (file.path !== grant.path || file.name !== grant.name || file.size !== grant.size ||
    (file.modified_at && file.modified_at !== grant.modified_at) || !grant.version) {
    throw new Error(changed)
  }
}

// Each iterator owns one HTTP response. Do not compare R2's ETag to the node's SHA-256.
async function* readSource(grant: TransferGrant, offset: number, node: boolean, signal: AbortSignal) {
  const response = await fetch(grant.url, {
    signal, redirect: 'error', referrerPolicy: 'no-referrer', credentials: 'same-origin',
    headers: offset ? { Range: `bytes=${offset}-` } : {},
  })
  const length = response.headers.get('Content-Length')
  const range = `bytes ${offset}-${grant.size - 1}/${grant.size}`
  if (response.status !== (offset ? 206 : 200) ||
      (offset && response.headers.get('Content-Range') !== range) ||
      (length !== null && Number(length) !== grant.size - offset) ||
      (node && response.headers.get('ETag') !== `"${grant.version}"`)) {
    throw new Error(response.status === 412 ? changed : incomplete)
  }
  if (!response.body) throw new Error(incomplete)
  const reader = response.body.getReader()
  try {
    while (true) {
      const { value, done } = await reader.read()
      if (done) break
      if (!value.length) continue
      offset += value.length
      if (offset > grant.size) throw new Error(incomplete)
      yield value
    }
    if (offset !== grant.size) throw new Error(incomplete)
  } finally {
    reader.releaseLock()
  }
}

async function within<T>(request: Promise<T>, ms: number) {
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    return await Promise.race([
      request,
      new Promise<undefined>(resolve => { timer = setTimeout(resolve, ms) }),
    ])
  } finally {
    clearTimeout(timer)
  }
}

export async function* fileBytes(
  grant: TransferGrant, accelerate: (proof: string, trigger?: TransferTrigger) => Promise<TransferGrant>,
  signal: AbortSignal, notify?: (event: TransferEvent) => void, file?: DownloadFile,
) {
  const direct = new AbortController()
  const node = new AbortController()
  function stop() { direct.abort(); node.abort() }
  signal.addEventListener('abort', stop, { once: true })
  let source = readSource(grant, 0, false, direct.signal)
  let offset = 0
  const started = performance.now()
  let lastByte = started
  let reason: TransferReason | null = null
  let statsToken = grant.stats_token
  let relay = grant.route === 'relay'
  let relayStarted = started
  let rangeStart: number | null = null
  let resumeAt: number | null = null
  let directEnd: number | undefined
  let complete = false
  let sampleEnd = lastByte + sampleMs
  let sampleOffset = 0
  let deadline = 0
  let offer: ReturnType<typeof connect> | undefined

  async function nextChunk(candidate: typeof source, position: number) {
    const chunk = await candidate.next()
    if (chunk.done) throw new Error(incomplete)
    return { candidate, end: position + chunk.value.length, bytes: chunk.value }
  }

  async function connect(proof: string, cause: TransferReason) {
    const next = grant.stats_token ? await accelerate(proof, {
      stats_token: grant.stats_token, reason: cause, trigger_at: offset,
      trigger_ms: Math.max(1, Math.round(performance.now() - started)),
    }) : await accelerate(proof)
    node.signal.throwIfAborted()
    checkGrant(grant, next)
    if (next.version !== grant.version) throw new Error(changed)
    statsToken ??= next.stats_token
    rangeStart = offset
    relayStarted = performance.now()
    return nextChunk(readSource(next, offset, true, node.signal), offset)
  }

  // The original stream can recover during authorization or the Range read.
  // Only switch when the node has a validated byte beyond our write cursor.
  async function raceNode(pending: ReturnType<typeof source.next>) {
    const original = pending.then(part => ({ part }), () => null)
    let failed = false
    while (offer) {
      const remaining = deadline - performance.now()
      const race = failed ? offer : Promise.race([original, offer])
      const result = await within(race, Math.max(0, remaining)).catch(() => undefined)
      signal.throwIfAborted()
      if (result === undefined || remaining <= 0) {
        node.abort()
        offer = undefined
        return
      }
      if (result === null) {
        failed = true
        continue
      }
      if ('part' in result) return result.part
      const unread = result.end - offset
      if (unread <= 0) {
        offer = nextChunk(result.candidate, result.end)
        continue
      }
      direct.abort()
      source = result.candidate
      relay = true
      offer = undefined
      return { done: false, value: result.bytes.subarray(-unread) }
    }
  }

  try {
    if (file) checkGrant(file, grant)
    while (true) {
      signal.throwIfAborted()
      const pending = source.next()
      let part
      if (grant.resume && !relay && !reason && offset < grant.size) {
        const readable = pending.catch(() => null)
        while (!part && !signal.aborted) {
          const now = performance.now()
          if (now >= lastByte + stallMs) {
            reason = 'stall'
            break
          }
          if (now >= sampleEnd) {
            // A fast start must not mask a subsequent slow window.
            if (offset - sampleOffset < minimumBytes) {
              reason = 'slow'
              break
            }
            sampleOffset = offset
            sampleEnd = now + sampleMs
          }
          // Keep the same read in flight when only the sample timer expires.
          const remaining = Math.min(lastByte + stallMs, sampleEnd) - now
          const result = await within(readable, Math.ceil(remaining))
          signal.throwIfAborted()
          if (result === null) {
            reason = offset ? 'interrupted' : 'connect_error'
            break
          }
          part = result
        }
        if (reason && !signal.aborted) {
          deadline = performance.now() + handoffMs
          offer = connect(grant.resume, reason)
        }
      }
      if (offer) part = await raceNode(pending)
      part ??= await within(pending, 45_000)
      signal.throwIfAborted()
      if (!part) throw new Error(incomplete)
      if (part.done) {
        complete = true
        return
      }
      lastByte = performance.now()
      if (relay && resumeAt === null) {
        resumeAt = offset
        directEnd = lastByte
        notify?.({ type: 'relayed' })
      }
      offset += part.value.length
      if (offer && offset === grant.size) {
        // The direct body is complete even if EOF is still pending. A late
        // grant must not issue a Range starting past the last byte.
        node.abort()
        offer = undefined
      }
      yield part.value
    }
  } finally {
    stop()
    signal.removeEventListener('abort', stop)
    if (statsToken && notify) {
      const end = performance.now()
      const directBytes = resumeAt ?? offset
      notify({ type: 'report', data: {
        stats_token: statsToken,
        status: complete ? 'complete' : signal.aborted ? 'cancelled' : 'failed',
        reason,
        direct_bytes: directBytes,
        relay_bytes: offset - directBytes,
        direct_ms: grant.route === 'relay' ? 0 : Math.max(directBytes ? 1 : 0, Math.round((directEnd ?? end) - started)),
        relay_ms: resumeAt === null ? 0 : Math.max(1, Math.round(end - relayStarted)),
        range_start: rangeStart,
        resume_at: resumeAt,
      } })
    }
  }
}
