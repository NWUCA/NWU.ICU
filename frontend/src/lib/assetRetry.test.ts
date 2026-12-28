import { afterEach, expect, it, vi } from 'vitest'
import { createApp, h, type App } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import { captureActionTokenFromUrl, clearActionToken, getActionToken } from './actionTokens'
import { loadFailure, retryableComponent, waitForRoute } from './assetRetry'

const component = { render: () => h('p', 'loaded') }
const failure = () => new TypeError('Failed to fetch dynamically imported module: ' + location.origin + '/assets/Course-XyZ_a123.js')
const retry = () => document.querySelector<HTMLButtonElement>('[data-asset-retry] button')
let app: App | undefined

afterEach(() => {
  app?.unmount()
  app = undefined
  document.querySelectorAll('[data-asset-retry],link[data-test-style]').forEach(node => node.remove())
  document.body.replaceChildren()
  history.replaceState({}, '', '/')
  clearActionToken('password-reset')
  vi.restoreAllMocks()
})

it('recognizes load failures but never turns a runtime error or a URL in the query into a retry target', () => {
  expect(loadFailure(new TypeError('undefined is not an object'))).toBeUndefined()
  const unreadable = Object.defineProperty(new Error(), 'message', { get() { throw new Error('private') } })
  expect(loadFailure(unreadable)).toBeUndefined()
  expect(loadFailure(new Error('Importing a module script failed.'))).toEqual({ category: 'module' })
  expect(loadFailure(new Error('error loading dynamically imported module: /assets/Test-ABCD1234.js')))
    .toEqual({ category: 'module', asset: 'ABCD1234' })
  expect(loadFailure(new TypeError('Failed to fetch dynamically imported module: https://external.invalid/?x=/assets/Test-ABCD1234.js')))
    .toEqual({ category: 'module' })
})

it('retries initial navigation only on demand and keeps email tokens out of the address', async () => {
  history.replaceState({}, '', '/user/forget-password#token=private')
  captureActionTokenFromUrl()
  const loader = vi.fn().mockRejectedValueOnce(failure()).mockRejectedValueOnce(failure()).mockResolvedValue(component)
  const router = createRouter({ history: createMemoryHistory(), routes: [{ path: location.pathname, component: loader }] })
  const ready = waitForRoute(router)
  await expect(router.push(location.pathname)).rejects.toThrow('dynamically')
  const first = retry()!
  expect(loader).toHaveBeenCalledOnce()
  expect(document.body.textContent).not.toMatch(/private|assets/)
  first.click()
  await vi.waitFor(() => expect(retry()).toBeTruthy())
  expect(retry()).not.toBe(first)
  expect(loader).toHaveBeenCalledTimes(2)
  retry()!.click()
  await ready
  expect(loader).toHaveBeenCalledTimes(3)
  expect(retry()).toBeNull()
  expect(router.currentRoute.value.fullPath).toBe('/user/forget-password')
  expect(getActionToken('password-reset')).toBe('private')
})

it('keeps the active page while navigation fails and removes stale retries on a different navigation', async () => {
  const loader = vi.fn().mockRejectedValueOnce(failure()).mockResolvedValue(component)
  const router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/', component }, { path: '/another', component }, { path: '/disk', component: loader },
  ] })
  await router.push('/')
  await waitForRoute(router)
  await expect(router.push('/disk?query=private#anchor')).rejects.toThrow()
  expect(router.currentRoute.value.path).toBe('/')
  expect(document.body.textContent).not.toContain('private')
  const stale = retry()!
  await router.push('/another')
  expect(retry()).toBeNull()
  stale.click()
  expect(loader).toHaveBeenCalledOnce()
})

it('replaces a failed build stylesheet before retrying the component and permits another failure', async () => {
  const asset = '/assets/Course-Uz8521za.css'
  const style = document.createElement('link')
  style.rel = 'stylesheet'
  style.href = asset
  style.dataset.testStyle = ''
  document.head.append(style)
  const loader = vi.fn().mockRejectedValueOnce(new Error('Unable to preload CSS for ' + asset)).mockResolvedValue(component)
  const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/', component: loader }] })
  const ready = waitForRoute(router)
  await expect(router.push('/')).rejects.toThrow()
  retry()!.click()
  expect(retry()!.disabled).toBe(true)
  style.nextElementSibling!.dispatchEvent(new Event('error'))
  await vi.waitFor(() => expect(retry()!.disabled).toBe(false))
  expect(loader).toHaveBeenCalledOnce()
  retry()!.click()
  style.nextElementSibling!.dispatchEvent(new Event('load'))
  await ready
  expect(style.isConnected).toBe(false)
  expect(loader).toHaveBeenCalledTimes(2)
})

it('recovers every failed stylesheet in a single preload without cloning working or external styles', async () => {
  const asset = '/assets/Home-abcdef12.css'
  const loader = vi.fn().mockRejectedValueOnce(new Error('Unable to preload CSS for ' + asset)).mockResolvedValue(component)
  const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/', component: loader }] })
  const ready = waitForRoute(router)
  const links = [asset, '/assets/Time-12345678.css', 'https://other.invalid/assets/Time-12345678.css', '/assets/Other-abcdefgh.css']
    .map((href, i) => {
      const link = document.createElement('link')
      link.href = href
      link.rel = 'stylesheet'
      link.dataset.testStyle = ''
      document.head.append(link)
      if (i !== 3) link.dispatchEvent(new Event('error'))
      return link
    })
  await expect(router.push('/')).rejects.toThrow()
  retry()!.click()
  expect(document.querySelectorAll('link[data-test-style]')).toHaveLength(6)
  links[0].nextElementSibling!.dispatchEvent(new Event('load'))
  links[1].nextElementSibling!.dispatchEvent(new Event('error'))
  await vi.waitFor(() => expect(retry()!.disabled).toBe(false))
  expect(loader).toHaveBeenCalledOnce()
  retry()!.click()
  expect(document.querySelectorAll('link[data-test-style]')).toHaveLength(5)
  links[1].nextElementSibling!.dispatchEvent(new Event('load'))
  await ready
  expect(links.map(link => link.isConnected)).toEqual([false, false, true, true])
  expect(loader).toHaveBeenCalledTimes(2)
})

it('recovers an async component without remounting its parent or losing draft input', async () => {
  const loader = vi.fn().mockRejectedValueOnce(failure()).mockResolvedValue({ [Symbol.toStringTag]: 'Module', default: component })
  const close = vi.fn()
  const Modal = retryableComponent(loader, close)
  const root = document.createElement('div')
  document.body.append(root)
  app = createApp({ render: () => h('div', [h('input'), h(Modal)]) })
  app.mount(root)
  root.querySelector('input')!.value = 'draft'
  await vi.waitFor(() => expect(retry()).toBeTruthy())
  retry()!.click()
  await vi.waitFor(() => expect(root.textContent).toContain('loaded'))
  expect(root.querySelector('input')!.value).toBe('draft')
  expect(close).not.toHaveBeenCalled()
})

it('keeps unrelated exceptions on the normal startup error path', async () => {
  const error = new TypeError('bad component')
  const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/', component: () => Promise.reject(error) }] })
  const ready = waitForRoute(router)
  await Promise.all([expect(router.push('/')).rejects.toBe(error), expect(ready).rejects.toBe(error)])
  expect(retry()).toBeNull()
})
