import { nextTick, watch, type ComputedRef, type Ref } from 'vue'
import { isResourceImage, resourceThumbnailUrl } from '@/lib/resourceBrowser'

type Authorize = (path: string, inline: boolean, signal: AbortSignal) => Promise<string>

function thumbnail(path: string, ticket: string) {
  const url = new URL(ticket, window.location.origin)
  if (url.origin !== window.location.origin || url.pathname !== '/api/resources/file/' || !url.search) return
  if (url.searchParams.has('path') && url.searchParams.get('path') !== path) return
  return resourceThumbnailUrl(path, url.pathname + url.search)
}

export function useReadmeImages(
  readmeContent: Ref<HTMLElement | undefined>,
  readmeCollapsed: Ref<boolean>,
  enabled: ComputedRef<boolean>,
  authorize: Authorize,
) {
  watch([readmeContent, readmeCollapsed, enabled], async ([root, collapsed, gated], _, onCleanup) => {
    if (!root || collapsed || !gated) return
    const controller = new AbortController()
    const { signal } = controller
    let observer: IntersectionObserver | undefined
    onCleanup(() => {
      controller.abort()
      observer?.disconnect()
      observer = undefined
    })

    // Cancel old work synchronously but wait for v-show and v-html before observing.
    await nextTick()
    if (signal.aborted) return
    const images = root.querySelectorAll<HTMLImageElement>('img[data-resource-path]:not([src])')
    if (!images.length) return

    // Each expansion owns its tickets. Repeated images share authorization but
    // receive a src only when their own placeholder approaches the viewport.
    const tickets = new Map<string, Promise<string>>()
    const pending = new Set<HTMLImageElement>()
    const limit = typeof IntersectionObserver === 'function' ? 2 : 1
    let active = 0
    async function drain() {
      while (!signal.aborted && active < limit && pending.size) {
        const image = pending.values().next().value!
        pending.delete(image)
        observer?.unobserve(image)
        const path = image.dataset.resourcePath
        if (!root?.contains(image) || image.hasAttribute('src') || !path?.startsWith('/') || !isResourceImage(path)) continue
        if (path.split('/').slice(1).some(part => !part || part.startsWith('.') || part.toLowerCase() === 'readme.md')) continue
        active++
        try {
          const ticket = tickets.get(path) ?? authorize(path, true, signal)
          tickets.set(path, ticket)
          const src = thumbnail(path, await ticket)
          if (src && !signal.aborted && root.contains(image) && image.dataset.resourcePath === path) image.src = src
        } catch { /* Keep the alt text when a thumbnail is unavailable. */ }
        finally { active-- }
      }
    }

    if (typeof IntersectionObserver !== 'function') {
      for (const image of images) pending.add(image)
      void drain()
      return
    }
    observer = new IntersectionObserver(entries => {
      if (signal.aborted) return
      for (const { target, isIntersecting } of entries) {
        if (!(target instanceof HTMLImageElement)) continue
        if (isIntersecting) pending.add(target)
        else pending.delete(target)
      }
      for (let i = active; i < limit && pending.size; i++) void drain()
    }, { rootMargin: '300px 0px' })
    for (const image of images) observer.observe(image)
  }, { immediate: true, flush: 'sync' })
}
