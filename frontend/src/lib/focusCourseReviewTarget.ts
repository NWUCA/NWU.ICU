const focusClasses = [
  'rounded-lg',
  'bg-blue-50/70',
  'ring-2',
  'ring-blue-200',
  'ring-offset-2',
  'transition-all',
  'duration-500',
  'ease-out',
]

const activeFocusClasses = [
  'bg-blue-50/70',
  'ring-2',
  'ring-blue-200',
  'ring-offset-2',
]

export const focusCourseReviewTarget = (element: HTMLElement) => {
  element.classList.add(...focusClasses)

  const clearFocusTimer = window.setTimeout(() => {
    element.classList.remove(...activeFocusClasses)
  }, 1600)
  const cleanupFocusTimer = window.setTimeout(() => {
    element.classList.remove(...focusClasses)
  }, 2200)

  return () => {
    window.clearTimeout(clearFocusTimer)
    window.clearTimeout(cleanupFocusTimer)
    element.classList.remove(...focusClasses)
  }
}

// Rich-text viewers and images above the target can finish laying out later.
// Stop following layout changes as soon as the reader takes control.
export const scrollToReviewTarget = (element: HTMLElement) => {
  let release: (() => void) | undefined
  const position = () => {
    const block = element.offsetHeight > window.innerHeight - 100 ? 'start' : 'center'
    element.scrollIntoView({ block, behavior: 'instant' })
  }
  const check = () => {
    if (!element.isConnected) return
    const { top, bottom } = element.getBoundingClientRect()
    if (bottom > top && (top < 60 || top > window.innerHeight - 120 || bottom < 100)) position()
    if (!release) release = focusCourseReviewTarget(element)
  }
  position()
  const frame = window.requestAnimationFrame(check)
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(check)
  observer?.observe(element.closest('main') ?? document.body)
  const events = ['wheel', 'pointerdown', 'touchstart', 'keydown']
  const stop = () => {
    window.cancelAnimationFrame(frame)
    observer?.disconnect()
    events.forEach(event => window.removeEventListener(event, stop))
  }
  events.forEach(event => window.addEventListener(event, stop, { passive: true }))
  const timeout = window.setTimeout(stop, 1600)
  return () => {
    window.clearTimeout(timeout)
    stop()
    release?.()
  }
}
