import DOMPurify from 'dompurify'
import { marked } from 'marked'
import { siteConfig } from './siteConfig'

export type ResourceEntry = {
  name: string
  path: string
  type: 'directory' | 'file'
  size: number | null
  modified_at: string | null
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
export function takeResourceSearchBootstrap(params: Record<string, string>): ResourceSearchPage | undefined {
  const element = document.getElementById('resource-search-bootstrap')
  if (!element) return
  element.remove()
  try {
    const { query, contents } = JSON.parse(element.textContent || '')
    if (!Object.entries(params).every(([key, value]) => query[key]?.toString() === value)) return
    if (!Array.isArray(contents.entries) || !Number.isSafeInteger(contents.total_count) || contents.total_count < 0) return
    if (![contents.page, contents.page_size].every(n => Number.isSafeInteger(n) && n > 0)) return
    return contents
  } catch { /* Fall back to the search API for an incomplete document. */ }
}

export const resourceFileUrl = (path: string, inline = false) =>
  `/api/resources/file/?${new URLSearchParams({ path, ...(inline ? { inline: '1' } : {}) })}`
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
    FORBID_TAGS: ['button', 'embed', 'form', 'iframe', 'input', 'object', 'style', 'template'],
    FORBID_ATTR: ['style', 'srcset', 'data-resource-path'],
  }) as HTMLElement
  const base = new URL(directory.replace(/\/?$/, '/').split('/').map(encodeURIComponent).join('/'), 'https://resource.invalid')
  for (const element of body.querySelectorAll('a, img')) {
    const attribute = element.tagName === 'IMG' ? 'src' : 'href'
    const value = element.getAttribute(attribute)
    if (!value) continue
    try {
      if (attribute === 'href' && value.startsWith('#')) continue
      const url = new URL(value, base)
      if (url.origin === base.origin) {
        const path = decodeURIComponent(url.pathname)
        if (path.split('/').some(part => part.toLowerCase() === 'readme.md' || part.startsWith('.'))) {
          element.removeAttribute(attribute)
          continue
        }
        element.setAttribute(attribute, attribute === 'src' ? resourceFileUrl(path, true) : resourcePageUrl(path) + url.hash)
      } else if (['http:', 'https:'].includes(url.protocol)) {
        element.setAttribute(attribute, url.href)
        if (attribute === 'href') {
          element.setAttribute('target', '_blank')
          element.setAttribute('rel', 'noopener noreferrer')
        }
      } else if (!(attribute === 'href' && url.protocol === 'mailto:')) {
        element.removeAttribute(attribute)
      }
      if (attribute === 'src') {
        element.setAttribute('loading', 'lazy')
        element.setAttribute('referrerpolicy', 'no-referrer')
        // Publish only the alt text until the current page obtains an inline ticket.
        if (deferImages && element.hasAttribute('src')) {
          const source = new URL(element.getAttribute('src')!, window.location.origin)
          if (source.origin === window.location.origin && source.pathname === '/api/resources/file/') {
            element.removeAttribute('src')
            const path = source.searchParams.get('path')
            if (path) element.setAttribute('data-resource-path', path)
          }
        }
      }
    } catch {
      element.removeAttribute(attribute)
    }
  }
  return body.innerHTML
}
