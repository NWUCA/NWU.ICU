import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { prepareEditorImage } from './editorImage'

const draw = vi.fn()
const encode = vi.fn()
const decode = vi.fn()
let dimensions: [number, number]

beforeEach(() => {
  dimensions = [5000, 4000]
  vi.stubGlobal('Image', class {
    naturalWidth = dimensions[0]
    naturalHeight = dimensions[1]
    decode = decode
  })
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = vi.fn(() => 'blob:original')
    static revokeObjectURL = vi.fn()
  })
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({ drawImage: draw } as unknown as CanvasRenderingContext2D)
  vi.spyOn(HTMLCanvasElement.prototype, 'toBlob').mockImplementation(encode)
  encode.mockImplementation((done: BlobCallback) => done(new Blob(['resized'], { type: 'image/webp' })))
})
afterEach(() => {
  vi.restoreAllMocks()
  vi.resetAllMocks()
  vi.unstubAllGlobals()
})

// jsdom doesn't implement Blob.arrayBuffer. Mock only the prefix read, keeping
// the actual File constructor, object identity, MIME and size checks.
function fixture(prefix: string, type = 'image/jpeg', name = 'photo.jpg') {
  const bytes = Uint8Array.from(prefix.padEnd(64, '\0'), c => c.charCodeAt(0))
  const file = new File([bytes], name, { type })
  vi.spyOn(file, 'slice').mockReturnValue({ arrayBuffer: async () => bytes.buffer } as Blob)
  return file
}

describe('rich text image upload policy', () => {
  it('rescales a small JPEG with 20 million pixels to the server limit without distorting it', async () => {
    const input = fixture('\xff\xd8\xff')
    const result = await prepareEditorImage(input)
    expect(result).toMatchObject({ file: { name: 'photo.webp', type: 'image/webp' } })
    const [, , , width, height] = draw.mock.calls[0]
    expect(width * height).toBeLessThanOrEqual(16_000_000)
    expect(width / height).toBeCloseTo(5000 / 4000, 3)
    expect(decode).toHaveBeenCalledOnce()
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:original')
  })

  it('retains the original image, including animation, when both limits are met exactly', async () => {
    dimensions = [4000, 4000]
    const file = fixture('GIF89a', 'image/gif')
    Object.defineProperty(file, 'size', { value: 25 * 1024 ** 2 })
    const result = await prepareEditorImage(file)
    expect('file' in result && result.file).toBe(file)
    expect(file.slice).not.toHaveBeenCalled()
    expect(draw).not.toHaveBeenCalled()
  })

  it.each([
    ['image/gif', 'GIF89a'],
    ['image/jpeg', 'GIF89a'], // misleading MIME
    ['image/webp', 'RIFF0000WEBPVP8X0000\x02'],
    ['image/png', '\x89PNG\r\n\x1a\n\0\0\0\0IHDR0000\0\0\0\0acTL'],
  ])('does not flatten a large animated %s', async (type, prefix) => {
    expect(await prepareEditorImage(fixture(prefix, type))).toMatchObject({ error: expect.stringContaining('动画') })
    expect(draw).not.toHaveBeenCalled()
    expect(URL.revokeObjectURL).toHaveBeenCalledOnce()
  })

  it.each([
    ['image/bmp', 'BM'],
    ['image/png', '\x89PNG\r\n\x1a\n\0\0\0\0IHDR0000\0\0\0\0IDAT'],
    ['image/webp', 'RIFF0000WEBPVP8X0000\x10'],
    ['image/webp', 'RIFF0000WEBPVP8L'],
  ])('checks the byte limit independently and respects browser fallback encoding for %s', async (type, prefix) => {
    dimensions = [3600, 3600]
    const file = fixture(prefix, type)
    Object.defineProperty(file, 'size', { value: 25 * 1024 ** 2 + 1 })
    encode.mockImplementationOnce((done: BlobCallback) => {
      const oversized = new Blob(['large'], { type: 'image/png' })
      Object.defineProperty(oversized, 'size', { value: 26 * 1024 ** 2 })
      done(oversized)
    }).mockImplementationOnce((done: BlobCallback) => done(new Blob(['smaller'], { type: 'image/png' })))
    expect(await prepareEditorImage(file)).toMatchObject({ file: { name: 'photo.png', type: 'image/png' } })
    expect(draw.mock.calls[1][3]).toBeLessThan(draw.mock.calls[0][3])
    expect(decode).toHaveBeenCalledOnce()
  })

  it('rejects unsupported formats and overly large inputs before decoding', async () => {
    for (const mime of ['image/tiff', 'image/x-icon', 'image/avif']) {
      expect(await prepareEditorImage(fixture('x', mime))).toHaveProperty('error')
    }
    const file = fixture('x')
    Object.defineProperty(file, 'size', { value: 100 * 1024 ** 2 + 1 })
    expect(await prepareEditorImage(file)).toMatchObject({ error: expect.stringContaining('100 MB') })
    expect(URL.createObjectURL).not.toHaveBeenCalled()
  })

  it('releases object URLs when the decoder rejects the file', async () => {
    decode.mockRejectedValueOnce(new Error('invalid image'))
    expect(await prepareEditorImage(fixture('broken'))).toHaveProperty('error')
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:original')
    expect(draw).not.toHaveBeenCalled()
  })
})
