import { afterEach, describe, expect, it, vi } from 'vitest'
import { focusCourseReviewTarget, scrollToReviewTarget } from './focusCourseReviewTarget'

afterEach(() => {
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

describe('focusCourseReviewTarget', () => {
  it('corrects a layout shift but leaves the reader in control after scrolling', () => {
    vi.useFakeTimers()
    const element = document.createElement('div')
    document.body.append(element)
    let notify!: () => void
    const disconnect = vi.fn()
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { notify = callback }
      observe() {}
      disconnect = disconnect
    })
    element.scrollIntoView = vi.fn()
    element.getBoundingClientRect = () => ({ top: 1500, bottom: 1700 } as DOMRect)
    const cleanup = scrollToReviewTarget(element)
    notify()
    expect(element.scrollIntoView).toHaveBeenCalledTimes(2)
    expect(element.classList.contains('ring-2')).toBe(true)
    window.dispatchEvent(new Event('wheel'))
    expect(disconnect).toHaveBeenCalledOnce()
    vi.advanceTimersByTime(100)
    expect(element.scrollIntoView).toHaveBeenCalledTimes(2)
    cleanup()
    element.remove()
  })

  it('highlights reviews and replies with the same animation', () => {
    vi.useFakeTimers()
    const element = document.createElement('div')

    const cleanup = focusCourseReviewTarget(element)

    expect(element.classList.contains('bg-blue-50/70')).toBe(true)
    expect(element.classList.contains('ring-2')).toBe(true)
    expect(element.classList.contains('transition-all')).toBe(true)

    vi.advanceTimersByTime(1600)
    expect(element.classList.contains('bg-blue-50/70')).toBe(false)
    expect(element.classList.contains('ring-2')).toBe(false)
    expect(element.classList.contains('transition-all')).toBe(true)

    vi.advanceTimersByTime(600)
    expect(element.className).toBe('')

    cleanup()
  })
})
