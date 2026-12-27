// A Blob URL inherits our origin. Never take the MIME type from a file or bucket.
const types = new Map([
  ['pdf', 'application/pdf'], ['txt', 'text/plain;charset=utf-8'],
  ['jpg', 'image/jpeg'], ['jpeg', 'image/jpeg'], ['png', 'image/png'],
  ['gif', 'image/gif'], ['webp', 'image/webp'],
])

export function previewMime(name: string) {
  const extension = /\.([a-z]+)$/i.exec(name)?.[1]
  return extension && types.get(extension.toLowerCase())
}
