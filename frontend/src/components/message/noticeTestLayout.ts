import { vi } from 'vitest'

// jsdom has no layout. Give the in-pane cards measurable, scrollable bounds.
export function mockNoticeLayout() {
  vi.useFakeTimers()
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (this.matches('article[data-notice-id]')) {
      const list = this.closest('.overflow-y-auto')!
      const index = Array.from(list.querySelectorAll('article')).indexOf(this)
      return new DOMRect(0, index * 180 - list.scrollTop, 350, 160)
    }
    return new DOMRect(0, 0, 350, 540)
  })
}
