import type { TransferDiagnostic, TransferGrant, TransferReason, TransferReport, TransferTrigger } from '@/types/api/resourceAccess'
import type { ResourceEntry } from './resourceBrowser'

export type DownloadFile = Pick<ResourceEntry, 'name' | 'path' | 'modified_at' | 'revision'> & { size: number }
export type Authorize = (index: number, resume?: string, trigger?: TransferTrigger) => Promise<TransferGrant>
export type TransferEvent = { type: 'relayed' } | { type: 'report'; data: TransferReport }

export const changed = '资料已更新，请刷新页面后重新选择。'
export class ResourceChanged extends Error {
  constructor() { super(changed) }
}
export class TransferThrottled extends Error {
  constructor() { super('下载请求过于频繁，请稍后重试。') }
}
const incomplete = '文件传输中断，请重试。'
class InvalidResponse extends Error {
  constructor() { super(incomplete) }
}
const stallMs = 3000
const sampleMs = 5000
const handoffMs = 10_000
const reportIntervalMs = 15_000
const mib = 1024 ** 2
const parallelism = 3

// A zero rate with explicit failure_only=false disables even failure handoffs.
// Older grants omit both fields and use the original 500 KB/s threshold.
function relayThreshold({ relay_min_bps, relay_failure_only }: TransferGrant) {
  if (relay_failure_only) return 0
  if (relay_min_bps === 0 && relay_failure_only === false) return null
  return relay_min_bps ?? 500_000
}

function checkGrant(file: DownloadFile, grant: TransferGrant) {
  if (file.path !== grant.path || file.name !== grant.name || file.size !== grant.size ||
    (file.modified_at && file.modified_at !== grant.modified_at) || !grant.version) {
    throw new ResourceChanged()
  }
}

async function request(url: string, signal: AbortSignal, range?: string) {
  const response = await fetch(url, {
    signal, redirect: 'error', referrerPolicy: 'no-referrer', credentials: 'same-origin',
    headers: range ? { Range: range } : {},
  })
  if (response.status === 429) throw new TransferThrottled()
  return response
}

function checkedBody(response: Response, expected: number) {
  const length = response.headers.get('Content-Length')
  if (!response.body || (length !== null && length !== String(expected))) throw new InvalidResponse()
  return response.body
}

async function* readBody(body: ReadableStream<Uint8Array>, remaining: number, signal: AbortSignal) {
  signal.throwIfAborted()
  const reader = body.getReader()
  const cancel = () => { void reader.cancel().catch(() => {}) }
  signal.addEventListener('abort', cancel, { once: true })
  try {
    while (true) {
      const { value, done } = await reader.read()
      signal.throwIfAborted()
      if (done) break
      if (!value.length) continue
      remaining -= value.length
      if (remaining < 0) throw new InvalidResponse()
      yield value
    }
    if (remaining) throw new Error(incomplete)
  } finally {
    signal.removeEventListener('abort', cancel)
    reader.releaseLock()
  }
}

// The node uses the file's SHA-256. R2 may use a multipart ETag instead.
async function* readSource(grant: TransferGrant, offset: number, node: boolean, signal: AbortSignal, end = grant.size) {
  const range = end < grant.size ? `bytes=${offset}-${end - 1}` : offset ? `bytes=${offset}-` : undefined
  const response = await request(grant.url, signal, range)
  if (response.status === 408 || response.status >= 500) throw new Error(incomplete)
  if (response.status !== (range ? 206 : 200) ||
      (range && response.headers.get('Content-Range') !== `bytes ${offset}-${end - 1}/${grant.size}`) ||
      (node && response.headers.get('ETag') !== `"${grant.version}"`)) {
    throw response.status === 412 ? new ResourceChanged() : new InvalidResponse()
  }
  const length = end - offset
  yield* readBody(checkedBody(response, length), length, signal)
}

type BufferedPart = {
  start: number
  tag: string
  body: ReadableStream<Uint8Array>
  received: number
  complete: boolean
}
type Ranges = { etag?: string; byEnd: Map<number, BufferedPart>; renewalFrom?: number }

// Drain later responses concurrently, but bound each queue by one part.
// Reserve a pull for EOF even when the queue holds exactly one full part.
function prefetch(
  body: ReadableStream<Uint8Array>, start: number, tag: string, length: number, maxBytes: number, signal: AbortSignal,
) {
  const input = readBody(body, length, signal)
  const part: BufferedPart = {
    start, tag, received: 0, complete: false,
    body: new ReadableStream<Uint8Array>({
      async pull(queue) {
        let chunk
        try {
          chunk = await input.next()
        } catch (error) {
          // The stream discards queued bytes on failure.
          part.received = 0
          throw error
        }
        if (chunk.done) {
          queue.close()
          part.complete = true
        } else {
          queue.enqueue(chunk.value)
          part.received += chunk.value.length
        }
      },
      async cancel() { await input.return(undefined) },
    }, { highWaterMark: Math.min(length + 1, maxBytes + 1), size: chunk => chunk.length }),
  }
  return part
}

// Count each direct byte once, including the unconsumed portion of the current part.
function receivedBytes(ranges: Ranges, offset: number) {
  let bytes = offset
  for (const part of ranges.byEnd.values()) {
    if (part.tag !== ranges.etag) continue
    const consumed = Math.max(0, offset - part.start)
    bytes += Math.max(0, part.received - consumed)
  }
  return bytes
}

// Snapshot only sealed, untouched streams. Ownership stays with the direct
// reader until the relay has actually overtaken its write cursor.
function cachedSuffix(ranges: Ranges, offset: number, end: number) {
  const suffix: BufferedPart[] = []
  let part = ranges.byEnd.get(end)
  while (part?.complete && part.start >= offset && part.tag === ranges.etag && !part.body.locked) {
    suffix.unshift(part)
    part = ranges.byEnd.get(part.start)
  }
  return suffix
}

function rangeBytes({ route, range_bytes: partSize, size }: TransferGrant) {
  if (route !== 'r2' || (partSize !== mib && partSize !== 4 * mib)) return 0
  return size >= 2 * partSize ? partSize : 0
}

async function* readRanges(
  grant: TransferGrant, ranges: Ranges, partSize: number, signal: AbortSignal, refresh?: () => Promise<TransferGrant>,
) {
  const deadline = (ttl: number | null) => performance.now() + ((ttl ?? Infinity) - 60) * 1000
  let renewAt = deadline(grant.expires_in)
  let url = grant.url
  let renewal: Promise<void> | undefined
  let cursor = 0

  async function open(start: number, end: number, abort: AbortSignal) {
    if (refresh && performance.now() >= renewAt) {
      // A pending renewal may belong to later speculative lanes. Attribute
      // it only if reading the file actually reaches the affected part.
      ranges.renewalFrom ??= start
      renewal ??= refresh().then(next => {
        url = next.url
        renewAt = deadline(next.expires_in)
        ranges.renewalFrom = undefined
        renewal = undefined
      })
      await renewal
    }
    abort.throwIfAborted()
    const response = await request(url, abort, `bytes=${start}-${end - 1}`)
    abort.throwIfAborted()
    if (!start && response.status === 200 && !response.headers.has('Content-Range')) {
      return { body: checkedBody(response, grant.size), length: grant.size, tag: null }
    }
    const tag = response.headers.get('ETag')
    if (response.status !== 206 ||
        response.headers.get('Content-Range') !== `bytes ${start}-${end - 1}/${grant.size}` ||
        !tag || !/^"[^"]+"$/.test(tag)) {
      throw response.status === 412 ? new ResourceChanged() : new Error(incomplete)
    }
    const length = end - start
    const body = checkedBody(response, length)
    if (!start) return { body, length, tag }
    const part = prefetch(body, start, tag, length, partSize, abort)
    ranges.byEnd.set(end, part)
    return { body: part.body, length, tag }
  }

  function launch() {
    const start = cursor
    // With no refresh capability, start a single tail response before expiry.
    cursor = !refresh && performance.now() >= renewAt ? grant.size : Math.min(grant.size, start + partSize)
    const controller = new AbortController()
    const result = open(start, cursor, controller.signal).catch((error: unknown) => {
      controller.abort()
      return { error }
    })
    return { controller, result, end: cursor }
  }

  // Keep completed speculative parts in the same window as in-flight requests.
  // Always observe rejections immediately, including after a relay has won.
  const window: ReturnType<typeof launch>[] = []
  const stop = () => { for (const lane of window) lane.controller.abort() }
  signal.addEventListener('abort', stop, { once: true })
  try {
    while (cursor < grant.size || window.length) {
      signal.throwIfAborted()
      while (cursor < grant.size && window.length < parallelism) window.push(launch())
      const head = window[0]
      const part = await head.result
      signal.throwIfAborted()
      if ('error' in part) throw part.error
      if (part.tag === null) {
        for (const lane of window.splice(1)) lane.controller.abort()
        ranges.byEnd.clear()
        cursor = grant.size
      } else {
        ranges.etag ??= part.tag
        if (ranges.etag !== part.tag) throw new ResourceChanged()
      }
      yield* readBody(part.body, part.length, head.controller.signal)
      ranges.byEnd.delete(head.end)
      window.shift()
    }
  } finally {
    signal.removeEventListener('abort', stop)
    stop()
  }
}

async function within<T>(request: Promise<T>, ms: number, signal?: AbortSignal) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let cancel: (() => void) | undefined
  try {
    return await Promise.race([
      request,
      new Promise<undefined>((resolve, reject) => {
        timer = setTimeout(resolve, ms)
        if (!signal) return
        cancel = () => reject(signal.reason)
        if (signal.aborted) cancel()
        else signal.addEventListener('abort', cancel, { once: true })
      }),
    ])
  } finally {
    clearTimeout(timer)
    if (cancel) signal?.removeEventListener('abort', cancel)
  }
}

export async function* fileBytes(
  grant: TransferGrant, accelerate: (proof: string, trigger?: TransferTrigger) => Promise<TransferGrant>,
  signal: AbortSignal, notify?: (event: TransferEvent) => void, file?: DownloadFile,
) {
  const direct = new AbortController()
  let node = new AbortController()
  function stop() { direct.abort(); node.abort() }
  signal.addEventListener('abort', stop, { once: true })
  const proof = grant.resume
  let minBps = relayThreshold(grant)
  const refresh = proof ? async () => {
    const next = await accelerate(proof, { refresh: true })
    checkGrant(grant, next)
    if (next.version !== grant.version || next.route !== 'r2') throw new ResourceChanged()
    // Refresh renews only the URL, retaining the original proof and stats token.
    minBps = relayThreshold(next)
    return next
  } : undefined
  const partSize = rangeBytes(grant)
  const ranges: Ranges = { byEnd: new Map() }
  let source = partSize ? readRanges(grant, ranges, partSize, direct.signal, refresh)
    : readSource(grant, 0, false, direct.signal)
  let offset = 0
  const started = performance.now()
  let lastByte = started
  let reason: TransferReason | null = null
  let metricReason: TransferReason | undefined
  let statsToken = grant.stats_token
  let relay = grant.route === 'relay'
  let relayStarted = started
  let relayEnd = grant.size
  let relayFinished: number | undefined
  let suffix: BufferedPart[] = []
  let reused = 0
  let rangeStart: number | null = null
  let resumeAt: number | null = null
  let directEnd: number | undefined
  let complete = false
  let sampleStart = started
  let sampleOffset = 0
  let deadline = 0
  let retryFailure = false
  let handoffs = 0
  let retryAfterReadError = false
  let offer: ReturnType<typeof connect> | undefined
  const diagnostics = new Set<TransferDiagnostic>()

  // Cumulative per-file counters survive lost ticks and handoffs. Only
  // adopted bytes count, including any reused direct tail after the relay.
  function report(status: TransferReport['status']) {
    if (!statsToken || !notify) return
    const end = performance.now()
    const directBytes = resumeAt === null ? offset : resumeAt + reused
    const initialRelay = grant.route === 'relay'
    notify({ type: 'report', data: {
      stats_token: statsToken,
      status,
      reason: metricReason ?? reason,
      ...(diagnostics.size && status !== 'progress' && !signal.aborted ? { diagnostics: [...diagnostics] } : {}),
      direct_bytes: directBytes,
      relay_bytes: offset - directBytes,
      direct_ms: initialRelay ? 0 : Math.max(directBytes ? 1 : 0, Math.round((directEnd ?? end) - started)),
      relay_ms: !initialRelay && resumeAt === null ? 0 : Math.max(1, Math.round((relayFinished ?? end) - relayStarted)),
      range_start: rangeStart,
      resume_at: resumeAt,
    } })
  }

  function readFailed() {
    if (relay) diagnostics.add(resumeAt === null ? 'relay_connect_failed' : 'relay_interrupted')
    else if (partSize) diagnostics.add(offset >= (ranges.renewalFrom ?? Infinity) ? 'refresh_failed' : 'part_failed')
  }

  async function nextChunk(candidate: typeof source, position: number) {
    const attempt = node.signal
    try {
      const chunk = await candidate.next()
      if (chunk.done) throw new Error(incomplete)
      return { candidate, end: position + chunk.value.length, bytes: chunk.value }
    } catch (error) {
      if (!attempt.aborted && retryable(error)) diagnostics.add('relay_connect_failed')
      throw error
    }
  }

  async function connect(proof: string, trigger: TransferTrigger) {
    handoffs++
    // A late grant from an expired attempt must not open a second body
    // or change the cursor of its replacement.
    const attempt = node.signal
    const next = await accelerate(proof, trigger).catch((error: unknown) => {
      if (trigger.reason === 'slow' && !(error instanceof ResourceChanged || error instanceof TransferThrottled)) return null
      throw error
    })
    attempt.throwIfAborted()
    if (!next) return 'denied' as const
    checkGrant(grant, next)
    if (next.version !== grant.version || (next.route && next.route !== 'relay')) throw new ResourceChanged()
    statsToken ??= next.stats_token
    metricReason = next.metric_reason ?? metricReason
    if (!relay) {
      suffix = cachedSuffix(ranges, offset, grant.size)
      relayEnd = suffix[0]?.start ?? grant.size
      if (relayEnd === offset) return 'covered' as const
      rangeStart = offset
      relayStarted = performance.now()
    }
    return nextChunk(readSource(next, offset, true, attempt, relayEnd), offset)
  }

  // The original stream can recover during authorization or the Range read.
  // Only switch when the node has a validated byte beyond our write cursor.
  async function raceNode(pending: ReturnType<typeof source.next>) {
    const original = pending.then(part => ({ part }), () => null)
    let failed = false
    while (offer) {
      const remaining = deadline - performance.now()
      const race = failed ? offer : Promise.race([original, offer])
      const result = await within(race, Math.max(0, remaining), signal).catch((error: unknown) => {
        // Authorization already completed. A reset before the first relay
        // byte is recoverable, unlike a policy denial or inconsistent data.
        if (rangeStart !== null && retryable(error)) return 'interrupted' as const
        return 'failed' as const
      })
      signal.throwIfAborted()
      if (result === 'failed' || result === 'interrupted' || result === 'covered' || result === undefined || remaining <= 0) {
        if (result === undefined || remaining <= 0) diagnostics.add('handoff_timeout')
        retryAfterReadError = result === 'interrupted' || (result !== 'failed' && performance.now() >= deadline)
        node.abort()
        offer = undefined
        return
      }
      if (result === null) {
        failed = true
        continue
      }
      if (result === 'denied') {
        // A tighter budget may still permit one failure handoff. The node
        // has never opened a body, so its controller can serve that attempt.
        offer = undefined
        retryFailure = true
        return
      }
      if ('part' in result) return result.part
      const unread = result.end - offset
      if (unread <= 0) {
        offer = nextChunk(result.candidate, result.end)
        continue
      }
      direct.abort()
      ranges.byEnd.clear()
      source = result.candidate
      relay = true
      offer = undefined
      return { done: false, value: result.bytes.subarray(-unread) }
    }
  }

  function retryable(error: unknown) {
    return !(error instanceof ResourceChanged || error instanceof TransferThrottled || error instanceof InvalidResponse)
  }

  // If the first race failed, a healthy direct stream still wins. Only
  // after an actual read failure may we ask again. A broken relay shares
  // this one retry, including when it was filling a gap before cached parts.
  async function readRemaining(pending: ReturnType<typeof source.next>) {
    let stalled = false
    try {
      const part = await within(pending, 45_000)
      if (part) return part
      stalled = true
      readFailed()
      throw new Error(incomplete)
    } catch (error) {
      signal.throwIfAborted()
      if (!proof || minBps === null || handoffs !== 1 || (!relay && !retryAfterReadError)
        || offset >= (relay ? relayEnd : grant.size) || !retryable(error)) throw error
    }
    direct.abort()
    node.abort()
    node = new AbortController()
    const recovery = await within(connect(proof, {
      stats_token: statsToken, reason: stalled ? 'stall' : offset ? 'interrupted' : 'connect_error',
      trigger_at: offset, trigger_ms: Math.max(1, Math.round(performance.now() - started)),
    }), 45_000, signal)
    signal.throwIfAborted()
    if (!recovery) diagnostics.add('handoff_timeout')
    if (!recovery || recovery === 'denied' || recovery === 'covered') throw new Error(incomplete)
    ranges.byEnd.clear()
    source = recovery.candidate
    relay = true
    return { done: false, value: recovery.bytes }
  }

  const timer = statsToken && notify ? setInterval(() => {
    if (!signal.aborted) report('progress')
  }, reportIntervalMs) : undefined
  try {
    if (file) checkGrant(file, grant)
    while (true) {
      signal.throwIfAborted()
      const reading = relay ? node.signal : direct.signal
      const pending = source.next().catch(error => {
        if (!reading.aborted) readFailed()
        throw error
      })
      let part
      // Keep the same pending read even if it failed during authorization.
      while (!part && !signal.aborted) {
        if (offer) {
          part = await raceNode(pending)
          continue
        }
        if (!proof || minBps === null || relay || (reason && !retryFailure) || offset >= grant.size) break
        const readable = pending.catch(error => error instanceof TransferThrottled ? error : null)
        let slowWindow
        while (!part && !signal.aborted) {
          const now = performance.now()
          if (now >= lastByte + stallMs) {
            reason = 'stall'
            break
          }
          const sampleEnd = retryFailure ? Infinity : sampleStart + sampleMs
          if (now >= sampleEnd) {
            // A fast start must not mask a subsequent slow window.
            const received = receivedBytes(ranges, offset)
            const bytes = Math.max(0, received - sampleOffset)
            const ms = Math.round(now - sampleStart)
            if (bytes * 1000 < minBps * ms) {
              slowWindow = { window_bytes: bytes, window_ms: ms }
              reason = 'slow'
              break
            }
            sampleOffset = received
            sampleStart = now
            continue
          }
          // Keep the same read in flight when only the sample timer expires.
          const remaining = Math.min(lastByte + stallMs, sampleEnd) - now
          const result = await within(readable, Math.ceil(remaining))
          signal.throwIfAborted()
          if (result instanceof TransferThrottled) throw result
          if (minBps === null) break
          if (result === null) {
            reason = offset ? 'interrupted' : 'connect_error'
            break
          }
          part = result
        }
        if (!part && reason && minBps !== null && !signal.aborted) {
          retryFailure = false
          deadline = performance.now() + handoffMs
          offer = connect(proof, {
            stats_token: grant.stats_token, reason, trigger_at: offset,
            trigger_ms: Math.max(1, Math.round(performance.now() - started)),
            ...slowWindow,
          })
        }
      }
      part ??= await readRemaining(pending)
      signal.throwIfAborted()
      if (part.done) {
        if (relay && suffix.length) {
          relayFinished = performance.now()
          for (const cached of suffix) {
            if (offset !== cached.start) throw new Error(incomplete)
            for await (const chunk of readBody(cached.body, cached.received, node.signal)) {
              reused += chunk.length
              offset += chunk.length
              yield chunk
            }
          }
        }
        if (offset !== grant.size) throw new Error(incomplete)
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
      if (offer && offset >= relayEnd) {
        // The direct body already covers the gap, even if EOF is still pending.
        node.abort()
        offer = undefined
      }
      yield part.value
    }
  } finally {
    clearInterval(timer)
    stop()
    signal.removeEventListener('abort', stop)
    report(complete ? 'complete' : signal.aborted ? 'cancelled' : 'failed')
  }
}
