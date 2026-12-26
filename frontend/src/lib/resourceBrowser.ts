import DOMPurify from 'dompurify'
import { marked } from 'marked'
import { siteConfig } from './siteConfig'

export type ResourceEntry = {
  name: string
  path: string
  type: 'directory' | 'file'
  size: number | null
  modified_at: string | null
  revision?: string
}
export type ResourceContents = ResourceEntry & {
  entries?: ResourceEntry[]
  page_size?: number
  readme: string
  readme_warning: string
  download_gate_enabled?: boolean
  indexable?: boolean
}
export const resourcePageUrl = (path: string) => '/disk' + path.replace(/\/+$/, '').split('/').map(encodeURIComponent).join('/')
export function resourceMetadata(data: ResourceContents) {
  const parent = data.path.split('/').slice(0, -1).filter(Boolean).at(-1)
  const title = data.path === '/' ? '资料下载' : data.type === 'file'
    ? `${data.name} - ${parent || '资料下载'}` : `${data.name} - 资料下载`
  const description = data.path === '/' ? `浏览和下载 ${siteConfig.site_name} 公开学习资料。`
    : `${data.name}，${data.type === 'file' ? `所属目录：${parent || '全部资料'}。查看文件信息与下载入口。` : '浏览目录中的学习资料和文件。'}`
  return { title, description, canonical: siteConfig.site_origin + resourcePageUrl(data.path), noindex: data.indexable === false }
}

export function takeResourceBootstrap(path: string): ResourceContents | undefined {
  const element = document.getElementById('resource-bootstrap')
  if (!element) return
  element.remove()
  try {
    const data = JSON.parse(element.textContent || '') as ResourceContents
    if (data.path === path && ['file', 'directory'].includes(data.type)) return data
  } catch { /* Fetch fresh data if the initial document is incomplete. */ }
}

export type ResourceSearchPage = { entries: ResourceEntry[]; total_count: number; page: number; page_size: number }
export function takeResourceSearchBootstrap(params: Record<string, string>): ResourceSearchPage | { retryAfter: number } | undefined {
  const element = document.getElementById('resource-search-bootstrap')
  if (!element) return
  element.remove()
  try {
    const { query, contents, retry_after: retryAfter } = JSON.parse(element.textContent || '')
    if (!Object.entries(params).every(([key, value]) => query[key]?.toString() === value)) return
    if (Number.isSafeInteger(retryAfter) && retryAfter > 0) return { retryAfter }
    if (!Array.isArray(contents.entries) || !Number.isSafeInteger(contents.total_count) || contents.total_count < 0) return
    if (![contents.page, contents.page_size].every(n => Number.isSafeInteger(n) && n > 0)) return
    return contents
  } catch { /* Fall back to the search API for an incomplete document. */ }
}

export const resourceFileUrl = (path: string, inline = false) =>
  `/api/resources/file/?${new URLSearchParams({ path, ...(inline ? { inline: '1' } : {}) })}`

// Automatic images must never fall back to fetching the original on a cache miss.
export const resourceThumbnailUrl = (path: string, authorizedUrl?: string) =>
  `${authorizedUrl || resourceFileUrl(path, true)}&thumbnail=1`

export const isResourceImage = (path: string) => /\.(png|jpe?g|gif|webp)$/i.test(path)

// Generate once when handing the URL to the browser. Native Range requests reuse it.
export function newResourceTransferUrl(path: string, inline = false) {
  const url = resourceFileUrl(path, inline)
  const nonce = globalThis.crypto?.randomUUID?.().replaceAll('-', '')
  return nonce ? `${url}&dl=${nonce}` : url
}
export const formatResourceSize = (size: number | null) => {
  if (size === null) return '—'
  if (size === 0) return '0 B'
  const unit = Math.min(Math.floor(Math.log(size) / Math.log(1024)), 4)
  return `${Number((size / 1024 ** unit).toFixed(2))} ${['B', 'KB', 'MB', 'GB', 'TB'][unit]}`
}

export async function renderResourceReadme(markdown: string, directory: string, deferImages = false) {
  const body = DOMPurify.sanitize(await marked.parse(markdown), {
    RETURN_DOM: true,
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['audio', 'button', 'embed', 'form', 'iframe', 'input', 'object', 'source', 'style', 'template', 'track', 'video'],
    FORBID_ATTR: ['style', 'srcset', 'poster', 'background', 'data-resource-path'],
  }) as HTMLElement
  const base = new URL(directory.replace(/\/?$/, '/').split('/').map(encodeURIComponent).join('/'), 'https://resource.invalid')
  for (const element of body.querySelectorAll('a, img')) {
    const attribute = element.tagName === 'IMG' ? 'src' : 'href'
    const value = element.getAttribute(attribute)
    if (!value) continue
    try {
      if (attribute === 'href' && value.startsWith('#')) continue
      const url = new URL(value, base)
      if (attribute === 'src') {
        element.removeAttribute('src')
        element.setAttribute('loading', 'lazy')
        element.setAttribute('referrerpolicy', 'no-referrer')
        if (!['http:', 'https:'].includes(url.protocol)) continue
        const siteApi = url.origin === window.location.origin && url.pathname.startsWith('/api/')
        if (url.origin !== base.origin && !siteApi) {
          element.setAttribute('src', url.href)
          continue
        }
        // Resolve local images once. Ignore access tokens and transfer parameters from Markdown.
        if (siteApi && /^\/api\/download\/[\da-f-]{36}\/$/i.test(url.pathname)) {
          element.setAttribute('src', url.pathname)
          continue
        }
        if (siteApi && url.pathname !== '/api/resources/file/') continue
        const path = siteApi ? url.searchParams.get('path') : decodeURIComponent(url.pathname)
        if (!path || !isResourceImage(path) || path.split('/').some(part => part.toLowerCase() === 'readme.md' || part.startsWith('.'))) continue
        if (deferImages) element.setAttribute('data-resource-path', path)
        else element.setAttribute('src', resourceThumbnailUrl(path))
        continue
      }
      if (url.origin === base.origin) {
        const path = decodeURIComponent(url.pathname)
        if (path.split('/').some(part => part.toLowerCase() === 'readme.md' || part.startsWith('.'))) {
          element.removeAttribute(attribute)
          continue
        }
        element.setAttribute(attribute, resourcePageUrl(path) + url.hash)
      } else if (['http:', 'https:'].includes(url.protocol)) {
        element.setAttribute(attribute, url.href)
        element.setAttribute('target', '_blank')
        element.setAttribute('rel', 'noopener noreferrer')
      } else if (url.protocol !== 'mailto:') {
        element.removeAttribute(attribute)
      }
    } catch {
      element.removeAttribute(attribute)
    }
  }
  return body.innerHTML
}
