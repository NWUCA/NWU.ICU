import type { InjectionKey } from 'vue'

const readmePreferenceKey = 'nwuicu:resource-readme-collapsed'
export const resourceDocumentKey: InjectionKey<{ readmeCollapsed: boolean; scrollTop: number }> = Symbol('resourceDocument')

export function readReadmePreference(fallback = false) {
  try {
    const saved = localStorage.getItem(readmePreferenceKey)
    return saved === null ? fallback : saved === 'true'
  } catch { return fallback }
}

export function saveReadmePreference(collapsed: boolean) {
  try { localStorage.setItem(readmePreferenceKey, String(collapsed)) } catch { /* Storage may be disabled. */ }
  // The next direct /disk request should render the same disclosure state.
  try {
    document.cookie = `resource_readme_collapsed=${collapsed}; Path=/disk; Max-Age=31536000; SameSite=Lax`
  } catch { /* The toggle also works without cookies. */ }
}

// Run immediately before Vue replaces the document, after the route has loaded.
export function captureResourceDocument() {
  const root = document.querySelector('#app > .resource-document')
  if (!root) return
  const details = root.querySelector<HTMLDetailsElement>('details.doc-readme')
  const initial = details?.hasAttribute('data-collapsed') ?? false
  const current = details ? !details.open : false
  const readmeCollapsed = current !== initial ? current : readReadmePreference(initial)
  if (details && readmeCollapsed !== initial) saveReadmePreference(readmeCollapsed)
  return { readmeCollapsed, scrollTop: window.scrollY }
}

export async function loadResourceStyles() {
  const preload = document.querySelector<HTMLLinkElement>('link#resource-styles[rel="preload"]')
  if (!preload) return
  // Wait for the stylesheet (including its imports), not just the preload.
  await new Promise<void>((resolve, reject) => {
    const link = document.createElement('link')
    link.rel = 'stylesheet'
    link.href = preload.href
    link.onload = () => { preload.remove(); resolve() }
    link.onerror = () => { link.remove(); reject(new Error('资料页样式加载失败')) }
    preload.after(link)
  })
}
