import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { downloadBytes } from './resourceDownload'
import { fileBytes } from './resourceTransfer'
import type { TransferGrant } from '@/types/api/resourceAccess'

const mib = 1024 ** 2
const bytes = new Uint8Array(7 * mib + 37)
// A period that does not divide the part size makes reordering and overlap observable.
for (let i = 0; i < bytes.length; i++) bytes[i] = i % 251
const grant: TransferGrant = {
  path: '/data.bin', name: 'data.bin', modified_at: '2026-01-01T00:00:00Z', size: 3 * mib,
  version: 'version', route: 'r2', url: 'https://r2.invalid/file', expires_in: 300,
  resume: 'proof', stats_token: 'token',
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

function part(index: number, size = grant.size) {
  const start = index * mib
  const end = Math.min(start + mib, size)
  return new Response(bytes.subarray(start, end), {
    status: 206,
    headers: {
      'Content-Length': String(end - start), 'Content-Range': `bytes ${start}-${end - 1}/${size}`,
      ETag: '"provider-multipart-3"',
    },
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
  expect(actual.findIndex((value, i) => value !== bytes[i])).toBe(-1)
}

describe('parallel R2 ranges', () => {
  it('bounds prefetch to three parts while two successive heads stall and commits out-of-order results in order', async () => {
    const first = delayedResponse()
    const fourth = delayedResponse()
    const size = bytes.length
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

  it.each([false, true])('splits exactly 2 MiB into two ranges at the threshold (ZIP %s)', async zip => {
    const file = { ...grant, size: 2 * mib }
    fetchFile.mockResolvedValueOnce(part(0, file.size)).mockResolvedValueOnce(part(1, file.size))
    const authorize = vi.fn().mockResolvedValue(file)
    const progress = vi.fn()
    const result = await collect(downloadBytes({ zip, files: [file] }, authorize, progress, controller.signal, notify))
    expect(authorize).toHaveBeenCalledExactlyOnceWith(0)
    expect(ranges()).toEqual(['bytes=0-1048575', 'bytes=1048576-2097151'])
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
    { route: 'r2', size: 2 * mib - 1, resume: 'proof' },
    { route: 'r2', size: 3 * mib, resume: 'proof', range_bytes: 0 },
    { route: 'relay', size: 3 * mib, resume: null },
    { route: 'local', size: 3 * mib, resume: null },
  ] as const)('uses one whole response for $route at $size bytes', async spec => {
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
    { size: 32 * mib - 1, expected: ['bytes=0-1048575', 'bytes=1048576-2097151', 'bytes=2097152-3145727'] },
    { size: 32 * mib, expected: ['bytes=0-4194303', 'bytes=4194304-8388607', 'bytes=8388608-12582911'] },
  ])('bounds concurrent part size at $size bytes and aborts all on cancellation', async ({ size, expected }) => {
    fetchFile.mockImplementation(pending)
    const failure = expect(collect(fileBytes({ ...grant, size }, accelerate, controller.signal, notify)))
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

  it('resumes a stalled first part inside the range and skips a racing direct prefix', async () => {
    let source!: ReadableStreamDefaultController<Uint8Array>
    const first = new ReadableStream<Uint8Array>({ start(c) { source = c } })
    let node!: ReadableStreamDefaultController<Uint8Array>
    const handoff = new ReadableStream<Uint8Array>({ start(c) { node = c } })
    fetchFile.mockResolvedValueOnce(new Response(first, { status: 206, headers: part(0).headers }))
      .mockResolvedValueOnce(part(1)).mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(new Response(handoff, {
        status: 206, headers: { ETag: '"version"', 'Content-Range': 'bytes 123-3145727/3145728' },
      }))
    source.enqueue(bytes.subarray(0, 123))
    const result = collect()
    await vi.advanceTimersByTimeAsync(3000)
    expect(ranges()[3]).toBe('bytes=123-')
    expect(notify).not.toHaveBeenCalled()
    source.enqueue(bytes.subarray(123, 456))
    await vi.advanceTimersByTimeAsync(1)
    node.enqueue(bytes.subarray(123, grant.size))
    node.close()
    checkContents(await result)
    expect(fetchFile).toHaveBeenCalledTimes(4)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', expect.objectContaining({
      reason: 'stall', trigger_at: 123,
    }))
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: expect.objectContaining({
        status: 'complete', direct_bytes: 456, relay_bytes: grant.size - 456, range_start: 123, resume_at: 456,
      }) }],
    ])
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
    fetchFile.mockResolvedValueOnce(part(0))
    if (fault === 'network error') fetchFile.mockRejectedValueOnce(new TypeError('offline'))
    else fetchFile.mockResolvedValueOnce(corrupt)
    fetchFile.mockResolvedValueOnce(part(2))
      .mockResolvedValueOnce(new Response(bytes.subarray(mib, grant.size), {
        status: 206, headers: { ETag: '"version"', 'Content-Range': 'bytes 1048576-3145727/3145728' },
      }))
    checkContents(await collect())
    expect(ranges()).toEqual(['bytes=0-1048575', 'bytes=1048576-2097151', 'bytes=2097152-3145727', 'bytes=1048576-'])
    expect(fetchFile.mock.calls[3][0]).toBe(relay.url)
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof', expect.objectContaining({
      reason: 'interrupted', trigger_at: mib,
    }))
    expect(notify.mock.calls).toEqual([
      [{ type: 'relayed' }],
      [{ type: 'report', data: expect.objectContaining({
        status: 'complete', direct_bytes: mib, relay_bytes: 2 * mib, range_start: mib, resume_at: mib,
      }) }],
    ])
  })
})
