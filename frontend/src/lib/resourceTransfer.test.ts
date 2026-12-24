import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { downloadBytes } from './resourceDownload'
import { fileBytes } from './resourceTransfer'

const direct = {
  path: '/资料/a', name: 'a', size: 6, version: 'same', modified_at: '2026-01-01T00:00:00Z',
  url: 'https://source.invalid/a', resume: 'proof', expires_in: 300,
}
const node = { ...direct, url: 'https://node.invalid/a', resume: null }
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

describe('resource streaming', () => {
  it('starts directly without a probe and ignores the provider ETag', async () => {
    fetchFile.mockResolvedValueOnce(new Response('abcdef', { headers: { ETag: 'multipart' } }))
    expect(await read()).toBe('abcdef')
    expect(fetchFile).toHaveBeenCalledOnce()
    expect(accelerate).not.toHaveBeenCalled()
  })
  it('switches once at the first five second sample even with continuous progress', async () => {
    const writer = stalled()
    fetchFile.mockResolvedValueOnce(resumed())
    const result = read()
    await vi.advanceTimersByTimeAsync(2000)
    writer.enqueue(encode('a'))
    await vi.advanceTimersByTimeAsync(2000)
    writer.enqueue(encode('b'))
    await vi.advanceTimersByTimeAsync(999)
    expect(accelerate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof')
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
    expect(await read()).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({})
  })
  it('stays direct at 500 KB/s when the file takes longer than the sample window', async () => {
    const writer = stalled()
    const result = (async () => {
      let bytes = 0
      for await (const chunk of fileBytes({ ...direct, size: 2_500_001 }, accelerate, controller.signal)) {
        bytes += chunk.length
      }
      return bytes
    })()
    for (let i = 0; i < 2; i++) {
      await vi.advanceTimersByTimeAsync(2000)
      writer.enqueue(new Uint8Array(1_250_000))
    }
    await vi.advanceTimersByTimeAsync(1500)
    writer.enqueue(encode('a'))
    writer.close()
    expect(await result).toBe(2_500_001)
    expect(accelerate).not.toHaveBeenCalled()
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
    const source = fileBytes({ ...direct, size }, accelerate, controller.signal)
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
    expect(accelerate).toHaveBeenCalledExactlyOnceWith('proof')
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
  ] as const)('keeps the direct stream on %s', async (_, response) => {
    const writer = stalled()
    fetchFile.mockResolvedValueOnce(response())
    writer.enqueue(encode('ab'))
    const result = read()
    await vi.advanceTimersByTimeAsync(3100)
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    writer.enqueue(encode('cdef'))
    writer.close()
    expect(await result).toBe('abcdef')
    expect(accelerate).toHaveBeenCalledOnce()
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
    const result = read().then(done)
    await vi.advanceTimersByTimeAsync(3100)
    expect(accelerate).toHaveBeenCalledOnce()
    writer.enqueue(encode('cdef'))
    writer.close()
    await vi.advanceTimersByTimeAsync(1)
    expect(done).toHaveBeenCalledWith('abcdef')
    await result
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
    const source = fileBytes(direct, accelerate, controller.signal)
    expect((await source.next()).value).toEqual(encode('ab'))
    const continued = source.next()
    await vi.advanceTimersByTimeAsync(3100)
    writer.enqueue(encode('cd'))
    expect((await continued).value).toEqual(encode('cd'))
    const result = read(source)
    handoff.enqueue(encode('c'))
    await vi.advanceTimersByTimeAsync(10)
    expect(fetchFile.mock.calls[0][1].signal.aborted).toBe(false)
    handoff.enqueue(encode('de'))
    handoff.enqueue(encode('f'))
    handoff.close()
    expect(await result).toBe('ef')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(accelerate).toHaveBeenCalledOnce()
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
  it.each(['reset', 'early EOF'])('resumes after a direct stream %s at the last received byte', async reason => {
    const writer = stalled()
    writer.enqueue(encode('ab'))
    fetchFile.mockResolvedValueOnce(resumed())
    const result = read()
    await vi.advanceTimersByTimeAsync(10)
    if (reason === 'reset') writer.error(new Error('connection reset'))
    else writer.close()
    await vi.advanceTimersByTimeAsync(1)
    expect(await result).toBe('abcdef')
    expect(fetchFile.mock.calls[1][1].headers).toEqual({ Range: 'bytes=2-' })
    expect(accelerate).toHaveBeenCalledOnce()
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
    await expect(read(downloadBytes(job, async () => direct, vi.fn(), controller.signal))).rejects.toThrow('更新')
    expect(fetchFile).toHaveBeenCalledOnce()
  })
  it('cancels an in-flight read without calling the accelerator', async () => {
    fetchFile.mockImplementationOnce((_, { signal }) => new Promise((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason))
    }))
    const result = read()
    controller.abort()
    await expect(result).rejects.toMatchObject({ name: 'AbortError' })
    expect(accelerate).not.toHaveBeenCalled()
  })
  it('never hands unsafe paths to the ZIP writer', async () => {
    const job = { zip: true, files: [{ ...direct, path: '/目录/../a' }] }
    await expect(read(downloadBytes(job, async () => direct, vi.fn(), controller.signal))).rejects.toThrow('路径')
    expect(fetchFile).not.toHaveBeenCalled()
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
    expect(authorize.mock.calls).toEqual([[0], [1], [1, 'proof']])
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
