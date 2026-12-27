import DOMPurify from 'dompurify'
import { marked } from 'marked'
import { isResourceImage, resourcePageUrl, resourceThumbnailUrl } from './resourceBrowser'

export async function renderResourceReadme(markdown: string, directory: string, deferImages = false) {
  if (!markdown) return ''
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
