import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref, type App } from 'vue'
import ResourceArchivePanel from './ResourceArchivePanel.vue'
import { useResourceArchives, type ArchiveController } from '@/lib/useResourceArchives'

vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ warning: vi.fn() }) }))

let app: App | undefined
let host: HTMLDivElement
let trigger: HTMLButtonElement
let control: ArchiveController
let originalOverflow: string
const flush = async () => { await nextTick(); await nextTick() }
beforeEach(() => {
  originalOverflow = document.body.style.overflow
  host = document.createElement('div')
  trigger = document.createElement('button')
  trigger.textContent = '打包下载'
  document.body.append(trigger, host)
  trigger.focus()
})
afterEach(() => {
  app?.unmount()
  app = undefined
  host.remove()
  trigger.remove()
  document.body.style.overflow = originalOverflow
})
function mount(open = true) {
  app = createApp({
    setup() {
      control = useResourceArchives(ref([]), ref('/'))
      control.state.panel = open
      control.state.ready = true
      return () => h(ResourceArchivePanel, { control })
    },
  })
  app.mount(host)
}

describe('ResourceArchivePanel keyboard and page state', () => {
  it('ignores Escape while busy, protects an unsaved ZIP and closes after saving', async () => {
    mount()
    control.state.ready = false
    control.state.busy = true
    await flush()
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!
    const escape = () => dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    expect(escape()).toBe(false)
    await flush()
    expect(control.state.panel).toBe(true)
    expect(dialog.textContent).toContain('取消打包')
    expect(dialog.textContent).not.toContain('仍然关闭')

    control.state.busy = false
    control.state.ready = true
    await flush()
    expect(escape()).toBe(false)
    await flush()
    expect(dialog.textContent).toContain('尚未保存，关闭后需要重新下载')
    expect(dialog.textContent).toContain('保存 ZIP')
    expect(dialog.textContent).toContain('仍然关闭')
    expect(escape()).toBe(false)
    expect(control.state.panel).toBe(true)
    control.state.saved = true
    await flush()
    expect(dialog.textContent).toContain('已发起保存')
    expect(escape()).toBe(false)
    await flush()
    expect(document.querySelector('[role="dialog"]')).toBeNull()
    expect(document.activeElement).toBe(trigger)
  })

  it('focuses an initially open panel and restores the trigger and prior scroll state on close', async () => {
    document.body.style.overflow = 'clip'
    mount()
    await flush()
    expect(document.body.style.overflow).toBe('hidden')
    expect(document.activeElement).toBe(document.querySelector('[role="dialog"]'))
    document.querySelector<HTMLButtonElement>('[aria-label="关闭打包窗口"]')!.click()
    await flush()
    const dialog = document.querySelector('[role="dialog"]')!
    expect(dialog.textContent).toContain('尚未保存')
    expect(dialog.textContent).toContain('保存 ZIP')
    ;[...dialog.querySelectorAll('button')].find(button => button.textContent === '仍然关闭')!.click()
    await flush()
    expect(document.querySelector('[role="dialog"]')).toBeNull()
    expect(document.body.style.overflow).toBe('clip')
    expect(document.activeElement).toBe(trigger)
  })

  it('cycles keyboard focus from the panel and both ends of its controls', async () => {
    mount()
    await flush()
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!
    const first = dialog.querySelector<HTMLButtonElement>('[aria-label="关闭打包窗口"]')!
    const last = [...dialog.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')].at(-1)!
    const tab = (shiftKey = false) => dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true }))
    expect(tab()).toBe(false)
    expect(document.activeElement).toBe(first)
    expect(tab(true)).toBe(false)
    expect(document.activeElement).toBe(last)
    expect(tab()).toBe(false)
    expect(document.activeElement).toBe(first)
  })

  it('restores an existing body scroll style when the open panel unmounts', async () => {
    document.body.style.overflow = 'auto'
    mount(false)
    await flush()
    expect(document.body.style.overflow).toBe('auto')
    control.state.panel = true
    await flush()
    expect(document.body.style.overflow).toBe('hidden')
    app!.unmount()
    app = undefined
    expect(document.body.style.overflow).toBe('auto')
    expect(document.activeElement).toBe(trigger)
  })
})
