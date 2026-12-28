import { defineAsyncComponent, type Component } from 'vue'
import { START_LOCATION, type Router } from 'vue-router'

// Never request a URL from an exception. Only an existing build stylesheet can
// be retried, and only its non-identifying build hash may leave the page.
function buildHash(file: string, type: 'css' | 'js') {
  try {
    const url = new URL(file, location.origin)
    const match = /^\/assets\/[\w.-]+-([\w-]{8})\.(js|css)$/.exec(url.pathname)
    if (url.origin === location.origin && match?.[2] === type) return match[1]
  } catch { /* No path or message is retained. */ }
}

export function loadFailure(error: unknown) {
  let message
  try {
    if (!(error instanceof Error)) return
    message = error.message
  } catch { return }
  if (typeof message !== 'string') return
  const style = /^Unable to preload CSS for (.+)$/.exec(message)
  const module = /^(?:Failed to fetch dynamically imported module|error loading dynamically imported module|Importing a module script failed|Failed to load module script)(?:[.:]?\s+(.*)|[.:]?)$/i.exec(message)
  if (!style && !module) return
  const category = style ? 'style' as const : 'module' as const
  const file = (style || module)?.[1]
  const asset = file && buildHash(file, style ? 'css' : 'js')
  return asset ? { category, asset } : { category }
}

// Vite remembers every preload but throws only the first failure from a batch.
// Capture link failures as well, before the router receives that first error.
const failedStyles = new WeakSet<HTMLLinkElement>()
function onStyleError(event: Event) {
  if (event.target instanceof HTMLLinkElement && event.target.rel === 'stylesheet') {
    failedStyles.add(event.target)
  }
}

function stylesToRestore(asset: string) {
  return Array.from(document.head.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]'))
    .filter(link => {
      const hash = buildHash(link.href, 'css')
      return hash && (failedStyles.delete(link) || hash === asset)
    })
}

function restoreStyle(link: HTMLLinkElement) {
  if (!link.isConnected) return
  // Chromium may expose an empty CSSStyleSheet even after the load failed.
  return new Promise<void>((resolve, reject) => {
    const fresh = link.cloneNode(false) as HTMLLinkElement
    fresh.onload = () => { link.remove(); resolve() }
    fresh.onerror = () => { fresh.remove(); reject() }
    link.after(fresh)
  })
}

let dismiss: (() => void) | undefined

// The document may still be showing server-rendered material, or the current
// route may have a live form. Do not replace the app or reload it on failure.
function offerRetry(error: unknown, retry: () => void, cancel?: () => void) {
  const failure = loadFailure(error)
  if (!failure) return false
  dismiss?.()
  const styles = failure.category === 'style' && failure.asset ? stylesToRestore(failure.asset) : []
  const notice = document.createElement('div')
  notice.dataset.assetRetry = ''
  notice.className = 'fixed inset-x-4 top-4 z-[10000] mx-auto flex max-w-lg items-center gap-3 rounded-lg border border-zinc-200 bg-white p-4 text-sm text-zinc-950 shadow-lg'
  const message = document.createElement('p')
  message.className = 'flex-1'
  message.setAttribute('role', 'alert')
  message.textContent = failure.category === 'style' ? '页面样式加载失败。' : '页面组件加载失败，请检查网络后重试。'
  const button = document.createElement('button')
  button.type = 'button'
  button.className = 'rounded-md bg-zinc-900 px-3 py-2 font-medium text-white disabled:opacity-60'
  button.textContent = '重试'
  const remove = () => {
    notice.remove()
    if (dismiss === close) dismiss = undefined
  }
  const close = () => { remove(); cancel?.() }
  button.onclick = async () => {
    button.disabled = true
    button.textContent = '正在重试…'
    if (styles.length && (await Promise.allSettled(styles.map(restoreStyle))).some(r => r.status === 'rejected')) {
      button.disabled = false
      button.textContent = '重试'
      return
    }
    if (!notice.isConnected) return
    remove()
    retry()
  }
  notice.append(message, button)
  if (cancel) {
    const hide = document.createElement('button')
    hide.type = 'button'
    hide.textContent = '关闭'
    hide.className = 'px-2 py-2 text-zinc-600'
    hide.onclick = close
    notice.append(hide)
  }
  document.body.append(notice)
  dismiss = close
  return true
}

export async function waitForRoute(router: Router) {
  document.addEventListener('error', onStyleError, true)
  router.afterEach((_to, _from, failure) => { if (!failure) dismiss?.() })
  router.onError((error, to, from) => {
    const initial = from === START_LOCATION
    offerRetry(error, () => {
      // Re-enter the normal guards. Preserve in-memory action tokens and never
      // send an absolute URL, or a captured token, through location.assign.
      void router.push({ path: to.path, query: to.query, hash: to.hash, replace: initial })
        .catch(() => { /* router.onError handles another failure */ })
    }, initial ? undefined : () => {})
  })
  // Vue Router rejects its current ready handlers on an initial load failure.
  // A new handler waits for the user's retry or a successful history navigation.
  for (;;) {
    try {
      await router.isReady()
      return
    } catch (error) {
      if (!loadFailure(error)) throw error
    }
  }
}

// Keep the original async component instance and its parent state on retry.
export function retryableComponent<T extends Component>(loader: () => Promise<{ default: T }>, close: () => void) {
  return defineAsyncComponent<T>({
    loader,
    onError(error, retry, fail) {
      if (!offerRetry(error, retry, () => { close(); fail() })) fail()
    },
  })
}
