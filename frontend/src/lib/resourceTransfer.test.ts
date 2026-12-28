import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { downloadBytes, type WorkerReply, type WorkerRequest } from './resourceDownload'
import { fileBytes, TransferThrottled } from './resourceTransfer'

const direct = {
  path: '/资料/a', name: 'a', size: 6, version: 'same', modified_at: '2026-01-01T00:00:00Z',
  url: 'https://source.invalid/a', resume: 'proof', expires_in: 300,
}
const node = { ...direct, url: 'https://node.invalid/a', resume: null }
const tracked = { ...direct, stats_token: 'ticket' }
const fetchFile = vi.fn()
const accelerate = vi.fn()
let controller: AbortController
const encode = (s: string) => new TextEncoder().encode(s)
function stalled() {
  let writer!: ReadableStreamDefaultController<Uint8Array>
  const stream = new ReadableStream<Uint8Array>({ start(c) { writer = c } })
  fetchFile.mockResolvedValueOnce(new Response(stream))
  return writer
}
async function slowPrefix(writer: ReadableStreamDefaultController<Uint8Array>) {
  await vi.advanceTimersByTimeAsync(2000)
  writer.enqueue(encode('a'))
  await vi.advanceTimersByTimeAsync(2000)
  writer.enqueue(encode('b'))
}
function resumed(start = 2, tag = '"same"', status = 206, content = 'cdef') {
  return new Response(content, { status, headers: { ETag: tag, 'Content-Range': `bytes ${start}-5/6` } })
}
async function read(source: AsyncIterable<Uint8Array> = fileBytes(direct, accelerate, controller.signal)) {
  const output: number[] = []
  for await (const chunk of source) output.push(...chunk)
  return new TextDecoder().decode(new Uint8Array(output))
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('fetch', fetchFile.mockReset())
  controller = new AbortController()
  accelerate.mockReset().mockResolvedValue(node)
})
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals() })

describe('worker write diagnostics', () => {
  it('forwards cumulative snapshots every 15 seconds and sends the final report before ready', async () => {
    const messages: WorkerReply[] = []
    const scope = {
      onmessage: (_event: { data: WorkerRequest }) => {},
      postMessage(message: WorkerReply) {
        messages.push(message)
        if (message.type === 'authorize') {
          scope.onmessage({ data: { type: 'grant', id: message.id, data: { ...tracked, resume: null } } })
        }
      },
    }
    vi.stubGlobal('navigator', {})
    vi.stubGlobal('self', scope)
    vi.resetModules()
    await import('./resourceDownload.worker')
    const writer = stalled()
    writer.enqueue(encode('ab'))
    scope.onmessage({ data: { type: 'start', job: { files: [tracked], zip: false } } })
    const reports = () => messages.flatMap(message => message.type === 'report' ? [message.data] : [])
    await vi.advanceTimersByTimeAsync(14_999)
    expect(reports()).toEqual([])
    await vi.advanceTimersByTimeAsync(1)
    const first = {
      stats_token: 'ticket', status: 'progress', reason: null, direct_bytes: 2, direct_ms: 15_000,
      relay_bytes: 0, relay_ms: 0, range_start: null, resume_at: null,
    }
    expect(reports()).toEqual([first])
    writer.enqueue(encode('cd'))
    await vi.advanceTimersByTimeAsync(15_000)
    const second = { ...first, direct_bytes: 4, direct_ms: 30_000 }
    expect(reports()).toEqual([first, second])
    await vi.advanceTimersByTimeAsync(250)
    writer.enqueue(encode('ef'))
    writer.close()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(reports()).toEqual([first, second, { ...first, status: 'complete', direct_bytes: 6, direct_ms: 30_250 }])
    expect(messages.slice(-2).map(message => message.type)).toEqual(['report', 'ready'])
  })
  it.each(['write', 'flush', 'getFile', 'ZIP write', 'ZIP flush', 'success'])('waits for the temporary file before reporting %s', async fault => {
    const error = new DOMException('private storage detail')
    let entries = 0
    const handle = {
      write: (data: Uint8Array) => {
        if (new TextDecoder().decode(data) === 'abcdef') entries++
        return fault === 'write' || (fault === 'ZIP write' && entries === 2) ? 0 : data.length
      },
      flush() { if (fault.endsWith('flush')) throw error },
      close: vi.fn(),
    }
    const file = {
      createSyncAccessHandle: async () => handle,
      getFile: async () => {
        if (fault === 'getFile') throw error
        return new Blob(['abcdef'])
      },
    }
    const directory = { keys: () => [], getFileHandle: async () => file, removeEntry: vi.fn(async () => {}) }
    vi.stubGlobal('navigator', { storage: { getDirectory: async () => ({ getDirectoryHandle: async () => directory }) } })
    vi.stubGlobal('crypto', { randomUUID: () => 'test' })
    const zip = fault.startsWith('ZIP')
    const files = zip ? [tracked, { ...tracked, name: 'b', path: '/b', stats_token: 'last' }] : [tracked]
    const messages: WorkerReply[] = []
    const scope = {
      onmessage: (_event: { data: WorkerRequest }) => {},
      postMessage(message: WorkerReply) {
        messages.push(message)
        if (message.type === 'authorize') {
          scope.onmessage({ data: { type: 'grant', id: message.id, data: files[message.index] } })
        }
      },
    }
    vi.stubGlobal('self', scope)
    vi.resetModules()
    await import('./resourceDownload.worker')
    fetchFile.mockImplementation(async () => new Response('abcdef'))
    scope.onmessage({ data: { type: 'start', job: { files, zip } } })
    await vi.waitFor(() => expect(messages.at(-1)?.type).toBe(fault === 'success' ? 'ready' : 'failed'))
    const reports = messages.flatMap(message => message.type === 'report' ? [message.data] : [])
    expect(reports).toHaveLength(files.length)
    if (zip) expect(reports[0]).toMatchObject({ stats_token: 'ticket', status: 'complete' })
    if (fault === 'success') {
      expect(reports[0].status).toBe('complete')
      expect(reports[0]).not.toHaveProperty('diagnostics')
    } else {
      expect(reports.at(-1)).toMatchObject({
        stats_token: zip ? 'last' : 'ticket', status: 'failed', reason: null, diagnostics: ['local_write_failed'],
      })
      expect(directory.removeEntry).toHaveBeenCalledOnce()
    }
    expect(JSON.stringify(reports)).not.toContain(error.message)
  })
})

describe('resource streaming', () => {
  it('keeps one clock across a handoff, reports stalls and stops after cancellation', async () => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    const body = new ReadableStream({ start(c) { c.enqueue(encode('c')) } })
    fetchFile.mockResolvedValueOnce(new Response(body, {
      status: 206, headers: { ETag: '"same"', 'Content-Range': 'bytes 2-5/6' },
    }))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(15_000)
    const snapshot = {
      stats_token: 'ticket', status: 'progress', reason: 'stall', direct_bytes: 2, relay_bytes: 1,
      direct_ms: 3000, relay_ms: 12_000, range_start: 2, resume_at: 2,
    }
    expect(notify.mock.calls).toEqual([[{ type: 'relayed' }], [{ type: 'report', data: snapshot }]])
    await vi.advanceTimersByTimeAsync(15_000)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: { ...snapshot, relay_ms: 27_000 } })
    controller.abort()
    await expect(result).rejects.toMatchObject({ name: 'AbortError' })
    await vi.advanceTimersByTimeAsync(30_000)
    expect(notify).toHaveBeenCalledTimes(4)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: { ...snapshot, status: 'cancelled', relay_ms: 27_000 } })
  })
  it('reports an initial relay wait and only includes diagnostics in the final failure', async () => {
    const writer = stalled()
    const notify = vi.fn()
    const result = read(fileBytes({ ...tracked, route: 'relay', resume: null }, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(15_000)
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: {
      stats_token: 'ticket', status: 'progress', reason: null, direct_bytes: 0, relay_bytes: 0,
      direct_ms: 0, relay_ms: 15_000, range_start: null, resume_at: null,
    } })
    writer.error(new Error('offline'))
    await expect(result).rejects.toThrow('offline')
    await vi.advanceTimersByTimeAsync(30_000)
    expect(notify).toHaveBeenCalledTimes(2)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'failed', diagnostics: ['relay_connect_failed'], relay_ms: 15_000,
    }) })
  })
  it('starts directly without a probe and ignores the provider ETag', async () => {
    fetchFile.mockResolvedValueOnce(new Response('abcdef', { headers: { ETag: 'multipart' } }))
    const notify = vi.fn()
    expect(await read(fileBytes(direct, accelerate, controller.signal, notify))).toBe('abcdef')
    expect(notify).not.toHaveBeenCalled()
    expect(fetchFile).toHaveBeenCalledOnce()
    expect(accelerate).not.toHaveBeenCalled()
  })
  it('switches once at the first five second sample even with continuous progress', async () => {
    const writer = stalled()
    fetchFile.mockResolvedValueOnce(resumed())
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(999)
    expect(accelerate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      stats_token: 'ticket', reason: 'slow', trigger_ms: 5000, trigger_at: 2,
      window_bytes: 2, window_ms: 5000,
    })
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: {
        stats_token: 'ticket', reason: 'slow', status: 'complete', direct_bytes: 2, relay_bytes: 4,
        direct_ms: 5000, relay_ms: 1, range_start: 2, resume_at: 2,
      } }],
    ])
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(true)
  })
  it('includes time waiting for headers and switches from offset zero without Range', async () => {
    fetchFile.mockReturnValueOnce(new Promise(() => {})).mockResolvedValueOnce(resumed(0, '"same"', 200, 'abcdef'))
    const result = read()
    await vi.advanceTimersByTimeAsync(3000)
    expect(await result).toBe('abcdef')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({})
  })
  it('retries immediately from zero when the direct connection fails', async () => {
    fetchFile.mockRejectedValueOnce(new TypeError('Failed to fetch'))
      .mockResolvedValueOnce(resumed(0, '"same"', 200, 'abcdef'))
    const notify = vi.fn()
    expect(await read(fileBytes(tracked, accelerate, controller.signal, notify))).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      stats_token: 'ticket', reason: 'connect_error', trigger_ms: 1, trigger_at: 0,
    })
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      reason: 'connect_error', direct_bytes: 0, relay_bytes: 6, range_start: 0, resume_at: 0,
    }) })
    expect(fetchFile.mock.calls[1][1].headers).toEqual({})
  })
  it.each([undefined, 500_000, 200_000])('stays direct exactly at the configured threshold (%s B/s)', async rate => {
    const writer = stalled()
    const size = (rate ?? 500_000) * 5 + 1
    const result = (async () => {
      let bytes = 0
      for await (const chunk of fileBytes({ ...direct, size, relay_min_bps: rate }, accelerate, controller.signal)) {
        bytes += chunk.length
      }
      return bytes
    })()
    for (let i = 0; i < 2; i++) {
      await vi.advanceTimersByTimeAsync(2000)
      writer.enqueue(new Uint8Array((size - 1) / 2))
    }
    await vi.advanceTimersByTimeAsync(1500)
    writer.enqueue(encode('a'))
    writer.close()
    expect(await result).toBe(size)
    expect(fetchFile).toHaveBeenCalledOnce()
    expect(accelerate).not.toHaveBeenCalled()
  })
  it.each([
    { relay_min_bps: 0 },
    { relay_min_bps: 0, relay_failure_only: true },
    { relay_min_bps: 500_000, relay_failure_only: true },
  ])('ignores slow progress but still hands off a stall without a stats token for %o', async policy => {
    const writer = stalled()
    fetchFile.mockResolvedValueOnce(resumed())
    const result = read(fileBytes({ ...direct, ...policy }, accelerate, controller.signal))
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(2999)
    expect(accelerate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      reason: 'stall', trigger_at: 2, trigger_ms: 7000,
    })
  })
  it.each([
    { resume: null, relay_min_bps: 500_000 },
    { relay_min_bps: 0, relay_failure_only: false },
  ])('does not request a handoff even during a stall for %o', async policy => {
    const writer = stalled()
    const result = read(fileBytes({ ...direct, ...policy }, accelerate, controller.signal))
    await vi.advanceTimersByTimeAsync(6000)
    expect(accelerate).not.toHaveBeenCalled()
    writer.enqueue(encode('abcdef'))
    writer.close()
    expect(await result).toBe('abcdef')
  })
  it('keeps receiving direct bytes when the server rejects a slow handoff', async () => {
    const writer = stalled()
    accelerate.mockRejectedValueOnce(new Error('relay denied'))
    const result = read(fileBytes({ ...direct, relay_min_bps: 200_000 }, accelerate, controller.signal))
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(1100)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      reason: 'slow', trigger_at: 2, trigger_ms: 5000, window_bytes: 2, window_ms: 5000,
    })
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    writer.enqueue(encode('cdef'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(fetchFile).toHaveBeenCalledOnce()
  })
  it.each(['stall', 'interrupted'])('allows one %s handoff after a slow request is denied', async failure => {
    const writer = stalled()
    const notify = vi.fn()
    fetchFile.mockResolvedValueOnce(resumed())
    let deny!: (reason: Error) => void
    accelerate.mockReturnValueOnce(new Promise((_, reject) => { deny = reject }))
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(1100)
    // The current direct read can fail before the policy response arrives.
    if (failure === 'interrupted') writer.error(new Error('offline'))
    await vi.advanceTimersByTimeAsync(100)
    deny(new Error('relay denied'))
    if (failure === 'stall') await vi.advanceTimersByTimeAsync(1800)
    expect(await result).toBe('abcdef')
    expect(accelerate.mock.calls).toEqual([
      ['proof', { stats_token: 'ticket', reason: 'slow', trigger_at: 2, trigger_ms: 5000, window_bytes: 2, window_ms: 5000 }],
      ['proof', { stats_token: 'ticket', reason: failure, trigger_at: 2, trigger_ms: failure === 'stall' ? 7000 : 5200 }],
    ])
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: failure, direct_bytes: 2, relay_bytes: 4, resume_at: 2,
    }) })
  })
  it('skips further slow samples and keeps R2 after the one failure retry is also denied', async () => {
    const writer = stalled()
    accelerate.mockRejectedValue(new Error('relay denied'))
    const result = read()
    await slowPrefix(writer)
    for (const c of 'cde') {
      await vi.advanceTimersByTimeAsync(2000)
      writer.enqueue(encode(c))
    }
    await vi.advanceTimersByTimeAsync(2999)
    expect(accelerate).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(6001)
    expect(accelerate).toHaveBeenCalledTimes(2)
    expect(accelerate).toHaveBeenLastCalledWith('proof', { reason: 'stall', trigger_at: 5, trigger_ms: 13_000 })
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    writer.enqueue(encode('f'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(fetchFile).toHaveBeenCalledOnce()
  })
  it('resumes once when a fast first window is followed by continuous slow progress', async () => {
    const writer = stalled()
    const size = 2_500_006
    let handoff!: ReadableStreamDefaultController<Uint8Array>
    const stream = new ReadableStream<Uint8Array>({ start(c) { handoff = c } })
    fetchFile.mockResolvedValueOnce(new Response(stream, {
      status: 206, headers: { ETag: '"same"', 'Content-Range': 'bytes 2500002-2500005/2500006' },
    }))
    accelerate.mockResolvedValueOnce({ ...node, size })
    const source = fileBytes({ ...direct, size, relay_min_bps: 200_000 }, accelerate, controller.signal)
    for (let i = 0; i < 2; i++) {
      const part = source.next()
      await vi.advanceTimersByTimeAsync(2000)
      writer.enqueue(new Uint8Array(1_250_000))
      expect((await part).value).toHaveLength(1_250_000)
    }
    const tail = read(source)
    await vi.advanceTimersByTimeAsync(2000)
    writer.enqueue(encode('a'))
    await vi.advanceTimersByTimeAsync(2000)
    writer.enqueue(encode('b'))
    await vi.advanceTimersByTimeAsync(1999)
    expect(accelerate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2500002-' })
    handoff.enqueue(encode('c'))
    await vi.advanceTimersByTimeAsync(6000)
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(true)
    handoff.enqueue(encode('def'))
    handoff.close()
    expect(await tail).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      reason: 'slow', trigger_at: 2_500_002, trigger_ms: 10_000, window_bytes: 2, window_ms: 5000,
    })
    expect(fetchFile).toHaveBeenCalledTimes(2)
  })
  it.each([
    ['full response', () => resumed(2, '"same"', 200)],
    ['wrong start', () => resumed(1)],
    ['wrong tag', () => resumed(2, '"changed"')],
    ['truncated before first chunk', () => resumed(2, '"same"', 206, '')],
    ['bad length', () => new Response('x', { status: 206, headers: {
      ETag: '"same"', 'Content-Range': 'bytes 2-5/6', 'Content-Length': '1',
    } })],
  ] as const)('keeps the direct stream on %s', async (fault, response) => {
    const writer = stalled()
    fetchFile.mockResolvedValueOnce(response())
    writer.enqueue(encode('ab'))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    writer.enqueue(encode('cdef'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledOnce()
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: {
      stats_token: 'ticket', reason: 'stall', status: 'complete', direct_bytes: 6, relay_bytes: 0,
      direct_ms: 3100, relay_ms: 0, range_start: 2, resume_at: null,
      ...(fault === 'truncated before first chunk' ? { diagnostics: ['relay_connect_failed'] } : {}),
    } })
  })
  it('waits for the first valid accelerated bytes before cancelling the original request', async () => {
    const writer = stalled()
    let handoff!: ReadableStreamDefaultController<Uint8Array>
    const stream = new ReadableStream<Uint8Array>({ start(c) { handoff = c } })
    fetchFile.mockResolvedValueOnce(new Response(stream, {
      status: 206, headers: { ETag: '"same"', 'Content-Range': 'bytes 2-5/6' },
    }))
    writer.enqueue(encode('ab'))
    const result = read()
    await vi.advanceTimersByTimeAsync(3050)
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    handoff.enqueue(encode('cdef'))
    handoff.close()
    expect(await result).toBe('abcdef')
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(true)
  })
  it.each(['authorization', 'first byte'])('finishes directly while waiting for %s', async phase => {
    const writer = stalled()
    let authorize!: (value: typeof node) => void
    if (phase === 'authorization') {
      accelerate.mockReturnValueOnce(new Promise(resolve => { authorize = resolve }))
    } else {
      fetchFile.mockReturnValueOnce(new Promise(() => {}))
    }
    writer.enqueue(encode('ab'))
    const done = vi.fn()
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify)).then(done)
    await vi.advanceTimersByTimeAsync(3100)
    expect(accelerate).toHaveBeenCalledOnce()
    writer.enqueue(encode('cdef'))
    writer.close()
    await vi.advanceTimersByTimeAsync(1)
    expect(done).toHaveBeenCalledWith('abcdef')
    await result
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'stall', direct_bytes: 6, relay_bytes: 0, relay_ms: 0,
      range_start: phase === 'authorization' ? null : 2, resume_at: null,
    }) })
    if (phase === 'authorization') {
      authorize(node)
      await vi.advanceTimersByTimeAsync(1)
      expect(fetchFile).toHaveBeenCalledOnce()
    } else {
      expect(fetchFile.mock.calls[1][1].signal.aborted).toBe(true)
    }
  })
  it('skips whole and partial overlapping chunks while the node catches up', async () => {
    const writer = stalled()
    let handoff!: ReadableStreamDefaultController<Uint8Array>
    const stream = new ReadableStream<Uint8Array>({ start(c) { handoff = c } })
    fetchFile.mockResolvedValueOnce(new Response(stream, {
      status: 206, headers: { ETag: '"same"', 'Content-Range': 'bytes 2-5/6' },
    }))
    writer.enqueue(encode('ab'))
    const notify = vi.fn()
    const source = fileBytes(tracked, accelerate, controller.signal, notify)
    expect((await source.next()).value).toEqual(encode('ab'))
    const continued = source.next()
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('cd'))
    expect((await continued).value).toEqual(encode('cd'))
    const result = read(source)
    handoff.enqueue(encode('c'))
    await vi.advanceTimersByTimeAsync(10)
    expect(notify).not.toHaveBeenCalled()
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    handoff.enqueue(encode('de'))
    await vi.advanceTimersByTimeAsync(50)
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'relayed' })
    handoff.enqueue(encode('f'))
    handoff.close()
    expect(await result).toBe('ef')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      stats_token: 'ticket', reason: 'stall', trigger_ms: 3000, trigger_at: 2,
    })
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: {
      stats_token: 'ticket', reason: 'stall', status: 'complete', direct_bytes: 4, relay_bytes: 2,
      direct_ms: 3110, relay_ms: 160, range_start: 2, resume_at: 4,
    } })
  })
  it('does not start a relay past the final direct byte while EOF is pending', async () => {
    const writer = stalled()
    let authorize!: (value: typeof node) => void
    accelerate.mockReturnValueOnce(new Promise(resolve => { authorize = resolve }))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('abcdef'))
    await vi.advanceTimersByTimeAsync(10)
    authorize(node)
    await vi.advanceTimersByTimeAsync(10)
    expect(fetchFile).toHaveBeenCalledOnce()
    writer.close()
    expect(await result).toBe('abcdef')
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'stall', direct_bytes: 6, relay_bytes: 0, range_start: null, resume_at: null,
    }) })
  })
  it('keeps a single handoff deadline even as the original makes progress', async () => {
    const writer = stalled()
    fetchFile.mockReturnValueOnce(new Promise(() => {}))
    writer.enqueue(encode('ab'))
    const result = read()
    await vi.advanceTimersByTimeAsync(9000)
    writer.enqueue(encode('cd'))
    await vi.advanceTimersByTimeAsync(4001)
    expect(fetchFile.mock.calls[1][1].signal.aborted).toBe(true)
    writer.enqueue(encode('ef'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledOnce()
  })
  it('reauthorizes at the current cursor after a slow handoff expires and the direct stream subsequently fails', async () => {
    const writer = stalled()
    let expired!: (grant: typeof node) => void
    let fresh!: (grant: typeof node & { metric_reason: 'slow' }) => void
    accelerate.mockReturnValueOnce(new Promise(resolve => { expired = resolve }))
      .mockReturnValueOnce(new Promise(resolve => { fresh = resolve }))
    fetchFile.mockResolvedValueOnce(resumed(4, '"same"', 206, 'ef'))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(11_100)
    expect(accelerate).toHaveBeenCalledOnce()
    writer.enqueue(encode('cd'))
    await vi.advanceTimersByTimeAsync(10)
    writer.error(new TypeError('range failed'))
    await vi.advanceTimersByTimeAsync(10)
    expect(accelerate).toHaveBeenNthCalledWith(2, 'proof', expect.objectContaining({
      stats_token: 'ticket', reason: 'interrupted', trigger_at: 4,
    }))
    // The original response may arrive after the replacement request starts.
    expired(node)
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchFile).toHaveBeenCalledOnce()
    fresh({ ...node, metric_reason: 'slow', url: '/reissued' })
    expect(await result).toBe('abcdef')
    expect(fetchFile).toHaveBeenLastCalledWith('/reissued', expect.objectContaining({ headers: { Range: 'bytes=4-' } }))
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'slow', direct_bytes: 4, relay_bytes: 2, range_start: 4, resume_at: 4,
      diagnostics: ['handoff_timeout'],
    }) })
  })
  it('resumes an adopted relay once without double-counting overlap or replacing the original report token', async () => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(resumed(2, '"same"', 206, 'cd'))
      .mockResolvedValueOnce(resumed(4, '"same"', 206, 'ef'))
    accelerate.mockResolvedValueOnce(node).mockResolvedValueOnce({ ...node, stats_token: 'new', url: '/fresh' })
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledTimes(2)
    expect(fetchFile.mock.calls[1][1].signal.aborted).toBe(true)
    expect(fetchFile).toHaveBeenLastCalledWith('/fresh', expect.objectContaining({ headers: { Range: 'bytes=4-' } }))
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: expect.objectContaining({
        stats_token: 'ticket', reason: 'stall', status: 'complete', direct_bytes: 2, relay_bytes: 4, range_start: 2, resume_at: 2,
        diagnostics: ['relay_interrupted'],
      }) }],
    ])
  })
  it.each(['short retry', 'changed version', 'wrong ETag', 'wrong range', 'HTTP 429', 'denied'])(
    'does not publish bad data or retry indefinitely after a broken relay and %s', async fault => {
      const writer = stalled()
      writer.enqueue(encode('ab'))
      fetchFile.mockResolvedValueOnce(resumed(2, '"same"', 206, 'cd'))
      accelerate.mockResolvedValueOnce(node)
      switch (fault) {
        case 'short retry': fetchFile.mockResolvedValueOnce(resumed(4, '"same"', 206, 'e')); break
        case 'changed version': accelerate.mockResolvedValueOnce({ ...node, version: 'new' }); break
        case 'wrong ETag': fetchFile.mockResolvedValueOnce(resumed(4, '"other"', 206, 'xy')); break
        case 'wrong range': fetchFile.mockResolvedValueOnce(resumed(3, '"same"', 206, 'xyz')); break
        case 'HTTP 429': fetchFile.mockResolvedValueOnce(new Response(null, { status: 429 })); break
        case 'denied': accelerate.mockRejectedValueOnce(new Error('denied')); break
      }
      const notify = vi.fn()
      const result = expect(read(fileBytes(tracked, accelerate, controller.signal, notify))).rejects.toThrow()
      await vi.advanceTimersByTimeAsync(3100)
      await result
      expect(accelerate).toHaveBeenCalledTimes(2)
      expect(fetchFile).toHaveBeenCalledTimes(['changed version', 'denied'].includes(fault) ? 2 : 3)
      expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
        status: 'failed', direct_bytes: 2, relay_bytes: fault === 'short retry' ? 3 : 2,
        diagnostics: ['relay_interrupted'],
      }) })
    },
  )
  it('cancels while a retry is waiting for authorization and ignores its late grant', async () => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(resumed(2, '"same"', 206, 'cd'))
    let resolve!: (grant: typeof node) => void
    accelerate.mockResolvedValueOnce(node).mockReturnValueOnce(new Promise(done => { resolve = done }))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    expect(accelerate).toHaveBeenCalledTimes(2)
    controller.abort()
    await expect(result).rejects.toMatchObject({ name: 'AbortError' })
    resolve(node)
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchFile).toHaveBeenCalledTimes(2)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({ status: 'cancelled' }) })
    expect(notify.mock.lastCall?.[0].data).not.toHaveProperty('diagnostics')
  })
  it('does not retry a throttled handoff if the direct stream later fails', async () => {
    const writer = stalled()
    accelerate.mockRejectedValueOnce(new TransferThrottled())
    const result = read()
    await slowPrefix(writer)
    await vi.advanceTimersByTimeAsync(1100)
    writer.error(new TypeError('direct failure'))
    await expect(result).rejects.toThrow('direct failure')
    expect(accelerate).toHaveBeenCalledOnce()
    expect(fetchFile).toHaveBeenCalledOnce()
  })
  it.each(['reset', 'HTTP 502', 'empty body'])('can recover a relay %s before its first byte if direct then fails', async fault => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    if (fault === 'reset') fetchFile.mockRejectedValueOnce(new TypeError('network down'))
    else if (fault === 'HTTP 502') fetchFile.mockResolvedValueOnce(new Response(null, { status: 502 }))
    else fetchFile.mockResolvedValueOnce(resumed(2, '"same"', 206, ''))
    fetchFile.mockResolvedValueOnce(resumed(4, '"same"', 206, 'ef'))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('cd'))
    await vi.advanceTimersByTimeAsync(10)
    expect(accelerate).toHaveBeenCalledOnce()
    writer.error(new TypeError('direct reset'))
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledTimes(2)
    expect(fetchFile.mock.calls[2][1].headers).toEqual({ Range: 'bytes=4-' })
    expect(notify.mock.lastCall?.[0].data.diagnostics).toEqual(['relay_connect_failed'])
  })
  it.each([403, 412, 429, 'bad metadata'])('never retries a rejected or invalid relay (%s)', async status => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(typeof status === 'number' ? new Response(null, { status }) : resumed(2, '"wrong"'))
    const result = read()
    await vi.advanceTimersByTimeAsync(3100)
    writer.error(new TypeError('direct reset'))
    await expect(result).rejects.toThrow('direct reset')
    expect(accelerate).toHaveBeenCalledOnce()
    expect(fetchFile).toHaveBeenCalledTimes(2)
  })
  it.each(['reset', 'early EOF'])('resumes after a direct stream %s at the last received byte', async reason => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(resumed())
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(10)
    if (reason === 'reset') writer.error(new Error('connection reset'))
    else writer.close()
    await vi.advanceTimersByTimeAsync(1)
    expect(await result).toBe('abcdef')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      stats_token: 'ticket', reason: 'interrupted', trigger_ms: 10, trigger_at: 2,
    })
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      reason: 'interrupted', direct_bytes: 2, relay_bytes: 4, range_start: 2, resume_at: 2,
    }) })
  })
  it('rejects a changed grant before connecting to the node', async () => {
    accelerate.mockResolvedValueOnce({ ...node, version: 'other' })
    const writer = stalled()
    const result = read()
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('abcdef'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(fetchFile).toHaveBeenCalledOnce()
  })
  it('does not publish a truncated or stale file', async () => {
    fetchFile.mockResolvedValueOnce(new Response('abc'))
    await expect(read(fileBytes(node, accelerate, controller.signal))).rejects.toThrow('传输中断')
    const job = { zip: false, files: [{ ...direct, size: 7 }] }
    const notify = vi.fn()
    await expect(read(downloadBytes(job, async () => tracked, vi.fn(), controller.signal, notify))).rejects.toThrow('更新')
    expect(fetchFile).toHaveBeenCalledOnce()
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'failed', reason: null, direct_bytes: 0, relay_bytes: 0,
    }) })
  })
  it('signals an initial relay only on its first byte and measures a partial failure', async () => {
    const writer = stalled()
    const notify = vi.fn()
    const result = read(fileBytes({ ...tracked, route: 'relay', resume: null }, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(10)
    expect(notify).not.toHaveBeenCalled()
    writer.enqueue(encode('ab'))
    await vi.advanceTimersByTimeAsync(50)
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'relayed' })
    writer.close()
    await expect(result).rejects.toThrow('传输中断')
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: {
      stats_token: 'ticket', status: 'failed', reason: null, direct_bytes: 0, relay_bytes: 2,
      diagnostics: ['relay_interrupted'],
      direct_ms: 0, relay_ms: 60, range_start: null, resume_at: 0,
    } })
  })
  it('distinguishes the trigger position from the later Range request and keeps the original token', async () => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    let resolve!: (value: typeof node & { stats_token: string }) => void
    accelerate.mockReturnValueOnce(new Promise(done => { resolve = done }))
    fetchFile.mockResolvedValueOnce(resumed(4, '"same"', 206, 'ef'))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('cd'))
    await vi.advanceTimersByTimeAsync(50)
    resolve({ ...node, stats_token: 'replacement' })
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', {
      stats_token: 'ticket', reason: 'stall', trigger_at: 2, trigger_ms: 3000,
    })
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=4-' })
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: {
      stats_token: 'ticket', status: 'complete', reason: 'stall', direct_bytes: 4, relay_bytes: 2,
      direct_ms: 3150, relay_ms: 1, range_start: 4, resume_at: 4,
    } })
  })
  it('cancels an in-flight read without calling the accelerator', async () => {
    fetchFile.mockImplementationOnce((_, { signal }) => new Promise((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason))
    }))
    const notify = vi.fn()
    const result = read(fileBytes(tracked, accelerate, controller.signal, notify))
    controller.abort()
    await expect(result).rejects.toMatchObject({ name: 'AbortError' })
    expect(accelerate).not.toHaveBeenCalled()
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'cancelled', reason: null, direct_bytes: 0, relay_bytes: 0, range_start: null, resume_at: null,
    }) })
  })
  it('never hands unsafe paths to the ZIP writer', async () => {
    const job = { zip: true, files: [{ ...direct, path: '/目录/../a' }] }
    await expect(read(downloadBytes(job, async () => direct, vi.fn(), controller.signal))).rejects.toThrow('路径')
    expect(fetchFile).not.toHaveBeenCalled()
  })
  it('reports ZIP members separately and excludes signed URLs, names, proofs and response errors', async () => {
    const first = { ...direct, name: '讲义', path: '/目录/讲义', size: 3, stats_token: 'first' }
    const authorize = vi.fn(async (index: number, proof?: string) => !index ? first : proof ? node : tracked)
    fetchFile.mockResolvedValueOnce(new Response('xyz'))
      .mockRejectedValueOnce(new TypeError('net::ERR_FAILED at https://secret.invalid/?key=123'))
      .mockResolvedValueOnce(resumed(0, '"same"', 200, 'abcdef'))
    const notify = vi.fn()
    const job = { zip: true, files: [first, direct] }
    await read(downloadBytes(job, authorize, vi.fn(), controller.signal, notify))
    expect(authorize.mock.calls).toEqual([[0], [1], [1, 'proof', {
      stats_token: 'ticket', reason: 'connect_error', trigger_at: 0, trigger_ms: 1,
    }]])
    expect(notify.mock.calls).toEqual([
      [{ type: 'report', data: {
        stats_token: 'first', status: 'complete', reason: null, direct_bytes: 3, relay_bytes: 0,
        direct_ms: 1, relay_ms: 0, range_start: null, resume_at: null,
      } }],
      [{ type: 'relayed' }],
      [{ type: 'report', data: {
        stats_token: 'ticket', status: 'complete', reason: 'connect_error', direct_bytes: 0, relay_bytes: 6,
        direct_ms: 0, relay_ms: 1, range_start: 0, resume_at: 0,
      } }],
    ])
  })
  it('resumes the second ZIP entry at its own offset and preserves the stored bytes and paths', async () => {
    const first = { ...direct, name: '讲义', path: '/目录/讲义', size: 3 }
    const authorize = vi.fn(async (index: number, proof?: string) => !index ? first : proof ? node : direct)
    fetchFile.mockResolvedValueOnce(new Response('xyz'))
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(resumed())
    const progress = vi.fn()
    const job = { zip: true, files: [first, direct] }
    const output: number[] = []
    const result = (async () => {
      for await (const chunk of downloadBytes(job, authorize, progress, controller.signal)) output.push(...chunk)
    })()
    await vi.advanceTimersByTimeAsync(3100)
    await result
    expect(authorize.mock.calls).toEqual([[0], [1], [1, 'proof', {
      reason: 'stall', trigger_at: 2, trigger_ms: 3000,
    }]])
    expect(fetchFile.mock.calls[2][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(progress).toHaveBeenLastCalledWith({ index: 1, received: 6, totalReceived: 9 })

    // Inspect the ZIP central directory and local stored data independently of the writer.
    const zip = new Uint8Array(output)
    const view = new DataView(zip.buffer)
    let cursor = view.getUint32(zip.length - 6, true)
    for (const [path, expected] of [['目录/讲义', 'xyz'], ['资料/a', 'abcdef']]) {
      expect(view.getUint32(cursor, true)).toBe(0x02014b50)
      expect(view.getUint16(cursor + 10, true)).toBe(0)
      const length = view.getUint32(cursor + 24, true)
      const name = view.getUint16(cursor + 28, true)
      const local = view.getUint32(cursor + 42, true)
      const start = local + 30 + name + view.getUint16(local + 28, true)
      expect(new TextDecoder().decode(zip.slice(cursor + 46, cursor + 46 + name))).toBe(path)
      expect(new TextDecoder().decode(zip.slice(start, start + length))).toBe(expected)
      cursor += 46 + name + view.getUint16(cursor + 30, true) + view.getUint16(cursor + 32, true)
    }
  })
})
