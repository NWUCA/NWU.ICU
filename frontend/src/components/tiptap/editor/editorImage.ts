// Match files/media.rs and files/r2.rs. Attachments and avatars use their own policies.
export const editorImageTypes = [
  'image/jpeg', 'image/jpg', 'image/png', 'image/apng', 'image/webp', 'image/gif', 'image/bmp',
]
const maxInputBytes = 100 * 1024 ** 2
const maxBytes = 25 * 1024 ** 2
const maxPixels = 16_000_000

// Canvas would silently keep a single animation frame. Only resize formats we
// can identify as static from a bounded prefix, even when the MIME is wrong.
async function canResize(file: File) {
  const data = new DataView(await file.slice(0, 256 * 1024).arrayBuffer())
  if (data.byteLength < 24) return false
  const tag = (offset: number) => data.getUint32(offset)
  if (data.getUint16(0) === 0xffd8 || data.getUint16(0) === 0x424d) return true // JPEG, BMP
  if (tag(0) === 0x52494646 && tag(8) === 0x57454250) { // RIFF WEBP
    const chunk = tag(12)
    return chunk === 0x56503820 || chunk === 0x5650384c // VP8, VP8L
      || (chunk === 0x56503858 && !(data.getUint8(20) & 0x02)) // VP8X animation flag
  }
  if (tag(0) === 0x89504e47) {
    // An APNG animation control chunk must precede the first IDAT.
    for (let pos = 8; pos + 8 <= data.byteLength; pos += 12 + tag(pos)) {
      if (tag(pos + 4) === 0x6163544c) return false // acTL
      if (tag(pos + 4) === 0x49444154) return true // IDAT
    }
  }
  return false
}

async function resize(image: HTMLImageElement, file: File) {
  const { naturalWidth: width, naturalHeight: height } = image
  const scale = Math.min(1, Math.sqrt(maxPixels / (width * height)), 8192 / Math.max(width, height))
  const canvas = document.createElement('canvas')
  try {
    // Browsers without WebP encoding fall back to PNG, which can still exceed
    // the byte limit. Shrink the output instead of repeatedly decoding the file.
    for (const ratio of [scale, scale * 0.75, scale * 0.5]) {
      canvas.width = Math.max(1, Math.floor(width * ratio))
      canvas.height = Math.max(1, Math.floor(height * ratio))
      const ctx = canvas.getContext('2d')
      if (!ctx) break
      ctx.drawImage(image, 0, 0, canvas.width, canvas.height)
      const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/webp', 0.9))
      if (blob?.size && blob.size <= maxBytes && ['image/webp', 'image/png'].includes(blob.type)) {
        const name = file.name.replace(/\.[^.]*$/, '') + (blob.type === 'image/png' ? '.png' : '.webp')
        return new File([blob], name, { type: blob.type })
      }
    }
  } finally {
    canvas.width = canvas.height = 0
  }
}

type PreparedImage = { file: File } | { error: string }

export async function prepareEditorImage(file: File): Promise<PreparedImage> {
  if (!editorImageTypes.includes(file.type)) {
    return { error: '仅支持 JPEG、PNG、WebP、GIF 和 BMP 图片。其他格式请先转换或作为文件上传。' }
  }
  if (file.size > maxInputBytes) return { error: '图片大小不能超过 100 MB，请先压缩。' }
  const url = URL.createObjectURL(file)
  try {
    const image = new Image()
    image.src = url
    await image.decode()
    const pixels = image.naturalWidth * image.naturalHeight
    if (!pixels) return { error: '无法读取图片尺寸，请重新选择图片。' }
    if (pixels <= maxPixels && file.size <= maxBytes) return { file }
    if (!await canResize(file)) {
      return { error: '这张图片可能含有动画，无法自动压缩。请将图片缩小到 1600 万像素和 25 MB 以内。' }
    }
    const scaled = await resize(image, file)
    if (scaled) return { file: scaled }
    return { error: '图片压缩失败，请尝试使用更小的图片。' }
  } catch {
    return { error: '无法处理图片，请检查格式或尝试使用更小的图片。' }
  } finally {
    URL.revokeObjectURL(url)
  }
}
