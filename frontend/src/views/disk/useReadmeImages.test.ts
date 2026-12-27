import { computed, effectScope, nextTick, ref, shallowRef } from 'vue'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { useReadmeImages } from './useReadmeImages'

const ticket = '/api/resources/file/?access=test'
const grant = (url: string) => ({ url, expires_in: 60, gate_enabled: true })
const authorize = vi.fn(async (_path: string, _inline: boolean, _signal: AbortSignal) => grant(ticket))
const settle = async () => { for (let i = 0; i < 6; i++) await nextTick() }
let scope = effectScope()
afterEach(() => {
  scope.stop()
  scope = effectScope()
  authorize.mockReset()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

function readme(...paths: string[]) {
  const root = document.createElement('div')
  const images = paths.map(path => {
    const image = document.createElement('img')
    image.dataset.resourcePath = path
    root.append(image)
    return image
  })
  return { root, images }
}

function setup(root: HTMLElement, collapsed = false) {
  const content = shallowRef<HTMLElement | undefined>(root)
  const hidden = ref(collapsed)
  const gated = ref(true)
  scope.run(() => useReadmeImages(content, hidden, computed(() => gated.value), authorize))
  return { content, hidden, gated }
}

function observe() {
  const observers: Observer[] = []
  class Observer {
    observe = vi.fn()
    unobserve = vi.fn()
    disconnect = vi.fn()
    constructor(readonly notify: IntersectionObserverCallback, readonly options: IntersectionObserverInit) {
      observers.push(this)
    }
    visible(...images: HTMLImageElement[]) {
      this.notify(images.map(target => ({ target, isIntersecting: true }) as unknown as IntersectionObserverEntry),
        this as unknown as IntersectionObserver)
    }
  }
  vi.stubGlobal('IntersectionObserver', Observer)
  return observers
}

function delayTicket() {
  let release!: (value: ReturnType<typeof grant>) => void
  authorize.mockReturnValueOnce(new Promise(resolve => { release = resolve }))
  return (url: string) => release(grant(url))
}

describe('gated README images', () => {
  it('waits for expansion and intersection, sharing tickets for repeated paths without loading distant copies', async () => {
    const observers = observe()
    const { root, images } = readme('/图.png', '/图.png', '/图.png')
    const { hidden } = setup(root, true)
    await settle()
    expect(observers).toHaveLength(0)
    hidden.value = false
    await settle()
    const observer = observers[0]
    expect(observer.options.rootMargin).toBe('300px 0px')
    expect(observer.observe).toHaveBeenCalledTimes(3)
    expect(authorize).not.toHaveBeenCalled()
    const release = delayTicket()
    observer.visible(images[0], images[1])
    expect(authorize).toHaveBeenCalledExactlyOnceWith('/图.png', true, expect.any(AbortSignal))
    release(ticket)
    await settle()
    expect(images[0].getAttribute('src')).toBe(ticket + '&thumbnail=1')
    expect(images[1].getAttribute('src')).toBe(ticket + '&thumbnail=1')
    expect(images[2].hasAttribute('src')).toBe(false)
    observer.visible(images[2])
    await settle()
    expect(images[2].getAttribute('src')).toBe(ticket + '&thumbnail=1')
    expect(authorize).toHaveBeenCalledOnce()
    hidden.value = true
    hidden.value = false
    await settle()
    expect(observers).toHaveLength(1)
  })

  it('retries a repeated path after a failed grant and renews it once its ticket expires', async () => {
    vi.useFakeTimers()
    const observers = observe()
    const { root, images } = readme('/a.png', '/a.png', '/a.png')
    authorize.mockRejectedValueOnce(new Error('offline'))
    setup(root)
    await settle()
    observers[0].visible(images[0])
    await settle()
    expect(images[0].hasAttribute('src')).toBe(false)
    observers[0].visible(images[1])
    await settle()
    expect(images[1].getAttribute('src')).toBe(ticket + '&thumbnail=1')
    vi.advanceTimersByTime(60_000)
    const renewed = '/api/resources/file/?access=renewed'
    authorize.mockResolvedValueOnce(grant(renewed))
    observers[0].visible(images[2])
    await settle()
    expect(images[2].getAttribute('src')).toBe(renewed + '&thumbnail=1')
    expect(authorize).toHaveBeenCalledTimes(3)
  })

  it.each(['collapse', 'navigate', 'disable', 'unmount'])('cancels pending and queued grants on %s', async action => {
    const observers = observe()
    const { root, images } = readme('/a.png', '/b.png', '/c.png')
    const { hidden, content, gated } = setup(root)
    await settle()
    const first = delayTicket()
    const second = delayTicket()
    const observer = observers[0]
    observer.visible(...images)
    expect(authorize).toHaveBeenCalledTimes(2)
    if (action === 'collapse') hidden.value = true
    if (action === 'navigate') content.value = readme('/a.png').root
    if (action === 'disable') gated.value = false
    if (action === 'unmount') scope.stop()
    expect(observer.disconnect).toHaveBeenCalledOnce()
    for (const [, , signal] of authorize.mock.calls) expect(signal.aborted).toBe(true)
    observer.visible(images[2])
    first(ticket)
    second(ticket)
    await settle()
    expect(authorize).toHaveBeenCalledTimes(2)
    expect(root.querySelector('img[src]')).toBeNull()
    if (action === 'collapse' || action === 'navigate') {
      hidden.value = false
      await settle()
      const target = content.value!.querySelector('img')!
      observers[1].visible(target)
      await settle()
      expect(authorize).toHaveBeenCalledTimes(3)
      expect(target.getAttribute('src')).toBe(ticket + '&thumbnail=1')
    }
  })

  it('falls back to serial authorization, skips invalid and existing sources, and continues after failures', async () => {
    vi.stubGlobal('IntersectionObserver', undefined)
    const { root, images } = readme('/already.png', '/.private/a.png', '/a.pdf', '/one.png', '/bad.png', '/two.png', '/two.png')
    images[0].src = 'https://example.org/source.png'
    const release = delayTicket()
    authorize.mockRejectedValueOnce(new Error('unavailable'))
    const { hidden } = setup(root, true)
    await settle()
    expect(authorize).not.toHaveBeenCalled()
    hidden.value = false
    await settle()
    expect(authorize).toHaveBeenCalledExactlyOnceWith('/one.png', true, expect.any(AbortSignal))
    release('https://example.org/api/resources/file/?access=wrong')
    await settle()
    await settle()
    expect(authorize.mock.calls.map(([path]) => path)).toEqual(['/one.png', '/bad.png', '/two.png'])
    expect(images[0].src).toBe('https://example.org/source.png')
    for (const image of images.slice(1, 5)) expect(image.hasAttribute('src')).toBe(false)
    for (const image of images.slice(5)) expect(image.getAttribute('src')).toBe(ticket + '&thumbnail=1')
  })
})
