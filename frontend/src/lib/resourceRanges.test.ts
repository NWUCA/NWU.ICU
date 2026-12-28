import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { downloadBytes } from './resourceDownload'
import { fileBytes } from './resourceTransfer'
import type { TransferGrant } from '@/types/api/resourceAccess'

const { hash } = await vi.importActual<{ hash(algorithm: string, data: Uint8Array): string }>('node:crypto')
const mib = 1024 ** 2
const bytes = new Uint8Array(8 * mib)
// A period that does not divide the part size makes reordering and overlap observable.
for (let i = 0; i < bytes.length; i++) bytes[i] = i % 251
const grant: TransferGrant = {
  path: '/data.bin', name: 'data.bin', modified_at: '2026-01-01T00:00:00Z', size: 3 * mib,
  version: 'version', route: 'r2', url: 'https://r2.invalid/file', expires_in: 300,
  resume: 'proof', stats_token: 'token', range_bytes: mib,
}
const relay = { ...grant, route: 'relay' as const, url: 'https://node.invalid/file', resume: null }
const fetchFile = vi.fn()
const accelerate = vi.fn()
const notify = vi.fn()
let controller: AbortController

beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('fetch', fetchFile.mockReset())
  accelerate.mockReset().mockResolvedValue(relay)
  notify.mockReset()
  controller = new AbortController()
})
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals() })

function part(index: number, size = grant.size, partSize = mib) {
  const start = index * partSize
  const end = Math.min(start + partSize, size)
  return new Response(bytes.subarray(start, end), {
    status: 206,
    headers: {
      'Content-Length': String(end - start), 'Content-Range': `bytes ${start}-${end - 1}/${size}`,
      ETag: '"provider-multipart-3"',
    },
  })
}

function streamingPart(index: number, size = grant.size) {
  let writer!: ReadableStreamDefaultController<Uint8Array>
  const body = new ReadableStream<Uint8Array>({ start(controller) { writer = controller } })
  return { writer, response: new Response(body, { status: 206, headers: part(index, size).headers }) }
}

function relayRange(start: number, end: number, body: BodyInit = bytes.subarray(start, end)) {
  return new Response(body, {
    status: 206,
    headers: { ETag: '"version"', 'Content-Range': `bytes ${start}-${end - 1}/${grant.size}` },
  })
}

const ranges = () => fetchFile.mock.calls.map(([, init]) => new Headers(init.headers).get('Range'))
const pending = (_: string, { signal }: { signal: AbortSignal }) => new Promise<Response>((_, reject) => {
  signal.addEventListener('abort', () => reject(signal.reason), { once: true })
})
function delayedResponse() {
  let resolve!: (response: Response) => void
  const promise = new Promise<Response>(done => { resolve = done })
  return { promise, resolve }
}

async function collect(source: AsyncIterable<Uint8Array> = fileBytes(grant, accelerate, controller.signal, notify)) {
  const result = new Uint8Array(bytes.length + 1024)
  let length = 0
  for await (const chunk of source) {
    result.set(chunk, length)
    length += chunk.length
  }
  return result.subarray(0, length)
}

function checkContents(actual: Uint8Array, size = grant.size) {
  expect(actual.byteLength).toBe(size)
  expect(hash('sha256', actual)).toBe(hash('sha256', bytes.subarray(0, size)))
}

describe('parallel R2 ranges', () => {
  it.each(['refresh_failed', 'part_failed'])('separates %s after a handoff timeout without exposing error text', async diagnostic => {
    const size = 4 * mib
    const first = delayedResponse()
    const file = { ...grant, size, expires_in: 61 }
    const fault = new Error('private response text')
    fetchFile.mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce(part(1, size)).mockResolvedValueOnce(part(2, size))
    accelerate.mockReturnValueOnce(new Promise(() => {}))
    if (diagnostic === 'refresh_failed') accelerate.mockRejectedValueOnce(fault)
    else {
      accelerate.mockResolvedValueOnce({ ...file, expires_in: 300 })
      fetchFile.mockRejectedValueOnce(fault)
    }
    accelerate.mockResolvedValueOnce({ ...relay, size, metric_reason: 'stall' })
    fetchFile.mockResolvedValueOnce(new Response(bytes.subarray(3 * mib, size), {
      status: 206, headers: { ETag: '"version"', 'Content-Range': 'bytes 3145728-4194303/4194304' },
    }))
    const result = collect(fileBytes(file, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(13_100)
    first.resolve(part(0, size))
    checkContents(await result, size)
    expect(accelerate).toHaveBeenCalledTimes(3)
    expect(notify.mock.lastCall?.[0].data).toMatchObject({
      status: 'complete', reason: 'stall', diagnostics: ['handoff_timeout', diagnostic],
      direct_bytes: 3 * mib, relay_bytes: mib,
    })
    expect(JSON.stringify(notify.mock.calls)).not.toContain(fault.message)
  })

  it('reauthorizes only the missing part of a broken relay while preserving both preloaded tail ranges', async () => {
    const first = streamingPart(0)
    first.writer.enqueue(bytes.subarray(0, 123))
    fetchFile.mockResolvedValueOnce(first.response).mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(relayRange(123, mib, bytes.subarray(123, 447)))
      .mockResolvedValueOnce(relayRange(447, mib))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3100)
    checkContents(await result)
    expect(ranges().slice(3)).toEqual(['bytes=123-1048575', 'bytes=447-1048575'])
    expect(accelerate).toHaveBeenCalledTimes(2)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', direct_bytes: 2 * mib + 123, relay_bytes: mib - 123, range_start: 123, resume_at: 123,
    }) })
  })
  it('bounds prefetch to three parts while two successive heads stall and commits out-of-order results in order', async () => {
    const first = delayedResponse()
    const fourth = delayedResponse()
    const size = 7 * mib + 37
    fetchFile.mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce(part(1, size)).mockResolvedValueOnce(part(2, size))
      .mockReturnValueOnce(fourth.promise)
      .mockResolvedValueOnce(part(4, size)).mockResolvedValueOnce(part(5, size))
      .mockResolvedValueOnce(part(6, size)).mockResolvedValueOnce(part(7, size))
    const result = collect(fileBytes({ ...grant, size }, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(2999)
    const initial = ['bytes=0-1048575', 'bytes=1048576-2097151', 'bytes=2097152-3145727']
    expect(ranges()).toEqual(initial)
    first.resolve(part(0, size))
    await vi.advanceTimersByTimeAsync(1500)
    const next = ['bytes=3145728-4194303', 'bytes=4194304-5242879', 'bytes=5242880-6291455']
    expect(ranges()).toEqual([...initial, ...next])
    fourth.resolve(part(3, size))
    checkContents(await result, size)
    expect(ranges()).toEqual([...initial, ...next, 'bytes=6291456-7340031', 'bytes=7340032-7340068'])
    expect(accelerate).not.toHaveBeenCalled()
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', direct_bytes: size, relay_bytes: 0, resume_at: null,
    }) })
  })

  it.each([false, true])('splits 8 MiB into two authorized 4 MiB requests (ZIP %s)', async zip => {
    const file = { ...grant, size: 8 * mib, range_bytes: 4 * mib }
    fetchFile.mockResolvedValueOnce(part(0, file.size, file.range_bytes))
      .mockResolvedValueOnce(part(1, file.size, file.range_bytes))
    const authorize = vi.fn().mockResolvedValue(file)
    const progress = vi.fn()
    const result = await collect(downloadBytes({ zip, files: [file] }, authorize, progress, controller.signal, notify))
    expect(authorize).toHaveBeenCalledExactlyOnceWith(0)
    expect(ranges()).toEqual(['bytes=0-4194303', 'bytes=4194304-8388607'])
    expect(progress).toHaveBeenLastCalledWith({ index: 0, received: file.size, totalReceived: file.size })
    if (zip) {
      const view = new DataView(result.buffer)
      expect(view.getUint32(0, true)).toBe(0x04034b50)
      expect(view.getUint16(8, true)).toBe(0)
      const start = 30 + view.getUint16(26, true) + view.getUint16(28, true)
      checkContents(result.subarray(start, start + file.size), file.size)
    } else checkContents(result, file.size)
  })

  it.each([
    { route: 'r2', size: 8 * mib - 1, range_bytes: 0 },
    { route: 'r2', size: 8 * mib - 1, range_bytes: 4 * mib },
    { route: 'r2', size: 8 * mib, range_bytes: undefined },
    { route: 'r2', size: 8 * mib, range_bytes: 2 * mib },
    { route: undefined, size: 8 * mib, range_bytes: mib },
    { route: 'relay', size: 3 * mib, resume: null },
    { route: 'local', size: 3 * mib, resume: null },
  ] as const)('uses a single response with grant %o', async spec => {
    fetchFile.mockResolvedValueOnce(new Response(bytes.subarray(0, spec.size)))
    checkContents(await collect(fileBytes({ ...grant, ...spec }, accelerate, controller.signal)), spec.size)
    expect(ranges()).toEqual([null])
    expect(accelerate).not.toHaveBeenCalled()
  })

  it('streams a whole first 200 response without a fourth request and aborts redundant ranges', async () => {
    fetchFile.mockResolvedValueOnce(new Response(bytes.subarray(0, grant.size), {
      headers: { 'Content-Length': String(grant.size) },
    })).mockImplementation(pending)
    checkContents(await collect())
    expect(fetchFile).toHaveBeenCalledTimes(3)
    expect(fetchFile.mock.calls.slice(1).every(([, init]) => init.signal.aborted)).toBe(true)
    expect(accelerate).not.toHaveBeenCalled()
  })

  it.each([
    { range_bytes: mib, expected: ['bytes=0-1048575', 'bytes=1048576-2097151', 'bytes=2097152-3145727'] },
    { range_bytes: 4 * mib, expected: ['bytes=0-4194303', 'bytes=4194304-8388607', 'bytes=8388608-12582911'] },
  ])('honors a $range_bytes byte grant and aborts all on cancellation', async ({ range_bytes, expected }) => {
    fetchFile.mockImplementation(pending)
    const failure = expect(collect(fileBytes({ ...grant, size: 12 * mib, range_bytes }, accelerate, controller.signal, notify)))
      .rejects.toMatchObject({ name: 'AbortError' })
    await vi.advanceTimersByTimeAsync(1)
    expect(ranges()).toEqual(expected)
    controller.abort()
    await failure
    expect(fetchFile.mock.calls.every(([, init]) => init.signal.aborted)).toBe(true)
    expect(accelerate).not.toHaveBeenCalled()
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'cancelled', direct_bytes: 0, relay_bytes: 0,
    }) })
  })

  it('renews the R2 URL once for new ranges while preserving the cursor and original metrics', async () => {
    const first = delayedResponse()
    const fourth = delayedResponse()
    const size = 7 * mib
    const renewed = { ...grant, size, url: 'https://r2.invalid/new', stats_token: 'unused' }
    accelerate.mockResolvedValueOnce(renewed)
    fetchFile.mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce(part(1, size)).mockResolvedValueOnce(part(2, size))
      .mockReturnValueOnce(fourth.promise).mockResolvedValueOnce(part(4, size))
      .mockResolvedValueOnce(part(5, size)).mockResolvedValueOnce(part(6, size))
    const result = collect(fileBytes({ ...grant, size, expires_in: 61 }, accelerate, controller.signal, notify))
    await vi.advanceTimersByTimeAsync(1100)
    expect(accelerate).not.toHaveBeenCalled()
    first.resolve(part(0, size))
    // The renewed URL has a new full lifetime, independent of the initial ticket.
    await vi.advanceTimersByTimeAsync(1100)
    fourth.resolve(part(3, size))
    checkContents(await result, size)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', { refresh: true })
    expect(fetchFile.mock.calls.map(([url]) => url)).toEqual([
      grant.url, grant.url, grant.url, renewed.url, renewed.url, renewed.url, renewed.url,
    ])
    expect(ranges().slice(3)).toEqual([
      'bytes=3145728-4194303', 'bytes=4194304-5242879', 'bytes=5242880-6291455', 'bytes=6291456-7340031',
    ])
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      stats_token: 'token', reason: null, status: 'complete',
      direct_bytes: size, relay_bytes: 0, range_start: null, resume_at: null,
    }) })
  })

  it('shares one pending refresh across all three lanes at the renewal deadline', async () => {
    const renewed = { ...grant, url: 'https://r2.invalid/renewed' }
    let approve!: (value: TransferGrant) => void
    accelerate.mockReturnValueOnce(new Promise<TransferGrant>(resolve => { approve = resolve }))
    for (let i = 0; i < 3; i++) fetchFile.mockResolvedValueOnce(part(i))
    const result = collect(fileBytes({ ...grant, expires_in: 60 }, accelerate, controller.signal))
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchFile).not.toHaveBeenCalled()
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', { refresh: true })
    approve(renewed)
    checkContents(await result)
    expect(fetchFile.mock.calls.map(([url]) => url)).toEqual([renewed.url, renewed.url, renewed.url])
  })

  it.each([true, false])('uses the refreshed policy without minting a new proof (failures allowed %s)', async allowed => {
    const renewed = { ...grant, resume: null, relay_min_bps: 0, relay_failure_only: allowed }
    accelerate.mockResolvedValueOnce(renewed)
    const first = delayedResponse()
    fetchFile.mockReturnValueOnce(first.promise).mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(new Response(bytes.subarray(0, grant.size), { headers: { ETag: '"version"' } }))
    const result = collect(fileBytes({ ...grant, expires_in: 60 }, accelerate, controller.signal))
    await vi.advanceTimersByTimeAsync(3100)
    expect(accelerate).toHaveBeenNthCalledWith(1, 'proof', { refresh: true })
    if (allowed) {
      expect(accelerate).toHaveBeenNthCalledWith(2, 'proof', {
        stats_token: 'token', reason: 'stall', trigger_at: 0, trigger_ms: 3000,
      })
    } else {
      expect(accelerate).toHaveBeenCalledOnce()
      first.resolve(part(0))
    }
    checkContents(await result)
  })

  it('opens a single full tail before expiry without a refresh proof', async () => {
    const size = 6 * mib
    const first = delayedResponse()
    fetchFile.mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce(part(1, size)).mockResolvedValueOnce(part(2, size))
      .mockResolvedValueOnce(new Response(bytes.subarray(3 * mib, size), {
        status: 206, headers: { ETag: '"provider-multipart-3"', 'Content-Range': 'bytes 3145728-6291455/6291456' },
      }))
    const result = collect(fileBytes({ ...grant, size, expires_in: 61, resume: null }, accelerate, controller.signal))
    await vi.advanceTimersByTimeAsync(1100)
    first.resolve(part(0, size))
    checkContents(await result, size)
    expect(ranges().slice(3)).toEqual(['bytes=3145728-6291455'])
    expect(accelerate).not.toHaveBeenCalled()
  })

  it('fills only the first gap, skips a racing direct prefix and appends two cached ranges', async () => {
    const { writer: source, response } = streamingPart(0)
    let node!: ReadableStreamDefaultController<Uint8Array>
    const handoff = new ReadableStream<Uint8Array>({ start(c) { node = c } })
    fetchFile.mockResolvedValueOnce(response)
      .mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(relayRange(123, mib, handoff))
    source.enqueue(bytes.subarray(0, 123))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3000)
    expect(ranges()[3]).toBe('bytes=123-1048575')
    expect(notify).not.toHaveBeenCalled()
    source.enqueue(bytes.subarray(123, 456))
    await vi.advanceTimersByTimeAsync(1)
    node.enqueue(bytes.subarray(123, mib))
    node.close()
    checkContents(await result)
    expect(fetchFile).toHaveBeenCalledTimes(4)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', expect.objectContaining({
      reason: 'stall', trigger_at: 123,
    }))
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: expect.objectContaining({
        status: 'complete', direct_bytes: 456 + 2 * mib, relay_bytes: mib - 456, range_start: 123, resume_at: 456,
      }) }],
    ])
  })

  it.each([
    { fault: 'middle incomplete', end: 2 * mib },
    { fault: 'middle ETag', end: 2 * mib },
    { fault: 'tail incomplete', end: grant.size },
    { fault: 'tail pending EOF', end: grant.size },
    { fault: 'tail ETag', end: grant.size },
  ])('reuses only contiguous, verified bytes up to EOF when $fault', async ({ fault, end }) => {
    const first = streamingPart(0)
    const middle = streamingPart(1)
    const tail = streamingPart(2)
    first.writer.enqueue(bytes.subarray(0, 123))
    if (fault === 'middle ETag') middle.response.headers.set('ETag', '"another-version"')
    if (fault === 'tail ETag') tail.response.headers.set('ETag', '"another-version"')
    fetchFile.mockResolvedValueOnce(first.response)
      .mockResolvedValueOnce(middle.response).mockResolvedValueOnce(tail.response)
      .mockResolvedValueOnce(relayRange(123, end))
    const result = collect()
    // The last part arrives before the middle one. Inject wrong bytes on untrusted responses.
    tail.writer.enqueue(fault.startsWith('tail') ? new Uint8Array(fault === 'tail incomplete' ? 8 : mib)
      : bytes.subarray(2 * mib, grant.size))
    if (fault !== 'tail pending EOF' && fault !== 'tail incomplete') tail.writer.close()
    await vi.advanceTimersByTimeAsync(100)
    middle.writer.enqueue(fault.startsWith('middle') ? new Uint8Array(fault === 'middle incomplete' ? 8 : mib)
      : bytes.subarray(mib, 2 * mib))
    if (fault !== 'middle incomplete') middle.writer.close()
    await vi.advanceTimersByTimeAsync(2900)
    expect(ranges().slice(3)).toEqual([end === grant.size ? 'bytes=123-' : 'bytes=123-2097151'])
    checkContents(await result)
    expect(accelerate).toHaveBeenCalledOnce()
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'stall', direct_bytes: grant.size - end + 123,
      relay_bytes: end - 123, range_start: 123, resume_at: 123,
    }) })
  })

  it.each([true, false])('requests a closed gap at zero only with a trusted first ETag (headers %s)', async headers => {
    if (headers) fetchFile.mockResolvedValueOnce(streamingPart(0).response)
    else fetchFile.mockImplementationOnce(pending)
    fetchFile.mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(headers ? relayRange(0, mib)
        : new Response(bytes.subarray(0, grant.size), { headers: { ETag: '"version"' } }))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3000)
    expect(ranges().slice(3)).toEqual([headers ? 'bytes=0-1048575' : null])
    checkContents(await result)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'stall', direct_bytes: headers ? 2 * mib : 0,
      relay_bytes: headers ? mib : grant.size, range_start: 0, resume_at: 0,
    }) })
  })

  it.each(['wrong end', 'wrong ETag', 'whole response'])('keeps the direct stream after an invalid gap reply: %s', async fault => {
    const first = streamingPart(0)
    const bad = fault === 'whole response' ? new Response(new Uint8Array(grant.size)) : relayRange(123, mib)
    if (fault === 'wrong end') bad.headers.set('Content-Range', 'bytes 123-3145727/3145728')
    if (fault === 'wrong ETag') bad.headers.set('ETag', '"other-version"')
    fetchFile.mockResolvedValueOnce(first.response)
      .mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2)).mockResolvedValueOnce(bad)
    first.writer.enqueue(bytes.subarray(0, 123))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3100)
    expect(ranges().slice(3)).toEqual(['bytes=123-1048575'])
    first.writer.enqueue(bytes.subarray(123, mib))
    first.writer.close()
    checkContents(await result)
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', direct_bytes: grant.size, relay_bytes: 0, range_start: 123, resume_at: null,
    }) })
  })

  it.each(['authorization', 'relay bytes'])('stops waiting for %s once R2 fills the gap before first range EOF', async phase => {
    const first = streamingPart(0)
    let approve!: (value: TransferGrant) => void
    if (phase === 'authorization') {
      accelerate.mockReturnValueOnce(new Promise<TransferGrant>(resolve => { approve = resolve }))
    }
    fetchFile.mockResolvedValueOnce(first.response)
      .mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2)).mockImplementationOnce(pending)
    first.writer.enqueue(bytes.subarray(0, 123))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3000)
    expect(accelerate).toHaveBeenCalledOnce()
    expect(ranges().slice(3)).toEqual(phase === 'authorization' ? [] : ['bytes=123-1048575'])
    const signal = fetchFile.mock.calls[3]?.[1].signal
    if (signal) expect(signal.aborted).toBe(false)
    first.writer.enqueue(bytes.subarray(123, mib))
    await vi.advanceTimersByTimeAsync(1)
    if (phase === 'authorization') {
      approve(relay)
      await vi.advanceTimersByTimeAsync(1)
      expect(fetchFile).toHaveBeenCalledTimes(3)
    } else expect(signal.aborted).toBe(true)
    expect(notify).not.toHaveBeenCalled()
    first.writer.close()
    checkContents(await result)
    expect(notify).toHaveBeenCalledExactlyOnceWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', reason: 'stall', direct_bytes: grant.size, relay_bytes: 0,
      range_start: phase === 'authorization' ? null : 123, resume_at: null,
    }) })
  })

  it.each([0, -1])('measures the five-second rate across all lanes at the threshold plus %i byte(s)', async delta => {
    const first = streamingPart(0)
    const cursor = 2_500_000 + delta - 2 * mib
    fetchFile.mockResolvedValueOnce(first.response).mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(relayRange(cursor, mib))
    const result = collect()
    await vi.advanceTimersByTimeAsync(2000)
    first.writer.enqueue(bytes.subarray(0, 200_000))
    await vi.advanceTimersByTimeAsync(2000)
    first.writer.enqueue(bytes.subarray(200_000, cursor))
    await vi.advanceTimersByTimeAsync(999)
    expect(accelerate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    if (delta === 0) {
      expect(accelerate).not.toHaveBeenCalled()
      first.writer.enqueue(bytes.subarray(cursor, mib))
      first.writer.close()
    } else {
      expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', expect.objectContaining({
        reason: 'slow', trigger_at: cursor, trigger_ms: 5000, window_bytes: 2_500_000 + delta, window_ms: 5000,
      }))
      expect(ranges().slice(3)).toEqual([`bytes=${cursor}-1048575`])
    }
    checkContents(await result)
    expect(notify).toHaveBeenLastCalledWith({ type: 'report', data: expect.objectContaining({
      status: 'complete', direct_bytes: delta === 0 ? grant.size : 2 * mib + cursor,
      relay_bytes: delta === 0 ? 0 : mib - cursor, resume_at: delta === 0 ? null : cursor,
    }) })
  })

  it.each(['network error', 'changed ETag', 'weak ETag', 'missing ETag', 'wrong Content-Range',
    'wrong Content-Length', 'truncated body', 'unexpected 200'])('resumes once at the committed offset after a middle %s', async fault => {
    const middle = part(1)
    // Corrupt the bytes too, so accepting the middle part cannot accidentally produce a valid file.
    let corrupt = new Response(new Uint8Array(mib), { status: 206, headers: middle.headers })
    switch (fault) {
      case 'changed ETag': corrupt.headers.set('ETag', '"other"'); break
      case 'weak ETag': corrupt.headers.set('ETag', 'W/"provider-multipart-3"'); break
      case 'missing ETag': corrupt.headers.delete('ETag'); break
      case 'wrong Content-Range': corrupt.headers.set('Content-Range', 'bytes 0-1048575/3145728'); break
      case 'wrong Content-Length': corrupt.headers.set('Content-Length', '64'); break
      case 'truncated body': corrupt = new Response('short', { status: 206, headers: middle.headers }); break
      case 'unexpected 200': corrupt = new Response(bytes.subarray(0, grant.size)); break
    }
    const first = delayedResponse()
    fetchFile.mockReturnValueOnce(first.promise)
    if (fault === 'network error') fetchFile.mockRejectedValueOnce(new TypeError('offline'))
    else fetchFile.mockResolvedValueOnce(corrupt)
    fetchFile.mockResolvedValueOnce(part(2)).mockResolvedValueOnce(relayRange(mib, 2 * mib))
    const result = collect()
    await vi.advanceTimersByTimeAsync(1)
    first.resolve(part(0))
    checkContents(await result)
    expect(ranges()).toEqual(['bytes=0-1048575', 'bytes=1048576-2097151', 'bytes=2097152-3145727', 'bytes=1048576-2097151'])
    expect(fetchFile.mock.calls[3][0]).toBe(relay.url)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', expect.objectContaining({
      reason: 'interrupted', trigger_at: mib,
    }))
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: expect.objectContaining({
        status: 'complete', direct_bytes: 2 * mib, relay_bytes: mib, range_start: mib, resume_at: mib,
      }) }],
    ])
  })
})
