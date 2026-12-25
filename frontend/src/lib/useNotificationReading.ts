import { nextTick, onUnmounted, useTemplateRef, watch, type Ref } from 'vue'
import { useRoute } from 'vue-router'
import { api } from './requests'
import { useShadcnToast } from './useShadcnToast'
import { useUser } from './useUser'

type Notice = { id: number; version?: string; unread?: boolean }

export function useNotificationReading(items: Ref<Notice[]>, loading: Ref<boolean>, label: string, refreshVersioned?: () => Promise<void>) {
  const list = useTemplateRef<HTMLElement>('noticeList')
  const { userInfo, fetchUnreadCount } = useUser(false)
  const route = useRoute()
  const message = useShadcnToast()
  const pending = new Set<Notice>()
  let timer: ReturnType<typeof setTimeout> | undefined
  let active = true
  let reconciling = false

  const post = async (candidates: Notice[]) => {
    const account = userInfo?.value?.id
    const page = items.value
    const notices = candidates.filter(item => item.unread !== false && !pending.has(item))
    if (!notices.length) return
    notices.forEach(item => pending.add(item))
    try {
      const result = await api.post({
        url: '/api/message/notifications/read/',
        query: {
          ids: notices.map(item => item.id),
          ...(refreshVersioned && notices.every(item => item.version)
            ? { versions: Object.fromEntries(notices.map(item => [item.id, item.version!])) }
            : {}),
        },
      })
      if (account !== userInfo?.value?.id) return
      if (result.status !== 200) throw new Error('Read receipt rejected')
      void fetchUnreadCount()
      if (refreshVersioned && result.content.updated !== notices.length) {
        // The count does not say which versions changed. Reload once, without
        // automatically acknowledging the replacement versions on render.
        if (active && page === items.value && !loading.value && !reconciling) {
          reconciling = true
          clearTimeout(timer)
          try {
            await refreshVersioned()
            await nextTick()
          } finally { reconciling = false }
        }
        return
      }
      notices.forEach(item => { item.unread = false })
    } catch {
      if (active && page === items.value && !loading.value) message.error(`标记${label}已读失败，请刷新重试`)
    } finally {
      notices.forEach(item => pending.delete(item))
    }
  }

  const visibleIds = () => {
    const ids = new Set<number>()
    const root = list.value
    if (!root || document.hidden || loading.value) return ids
    const frame = root.getBoundingClientRect()
    if (frame.width <= 0 || frame.height <= 0) return ids
    for (const card of root.querySelectorAll<HTMLElement>('article[data-notice-id]')) {
      const rect = card.getBoundingClientRect()
      const height = Math.min(rect.bottom, frame.bottom, window.innerHeight) - Math.max(rect.top, frame.top, 0)
      // Long announcements can be taller than the entire scroll pane.
      if (rect.height > 0 && rect.right > frame.left && rect.left < frame.right
        && height >= Math.min(100, rect.height / 2, frame.height / 2)) {
        ids.add(Number(card.dataset.noticeId))
      }
    }
    return ids
  }
  const schedule = () => {
    clearTimeout(timer)
    if (reconciling || document.hidden || loading.value || !items.value.some(item => item.unread !== false)) return
    const first = visibleIds()
    if (!first.size) return
    timer = setTimeout(() => {
      const stillVisible = visibleIds()
      void post(items.value.filter(item => first.has(item.id) && stillVisible.has(item.id)))
    }, 600)
  }

  const openNotice = (event: MouseEvent) => {
    const root = list.value
    const card = event.target instanceof Element
      ? event.target.closest('a')?.closest<HTMLElement>('article[data-notice-id]') : null
    if (!root || !card) return
    const id = Number(card.dataset.noticeId)
    const position = {
      path: route.fullPath, user: userInfo?.value?.id, id,
      offset: card.getBoundingClientRect().top - root.getBoundingClientRect().top,
      top: root.scrollTop,
    }
    // Vue Router preserves custom state on the current history entry.
    window.history.replaceState({ ...window.history.state, noticePosition: position }, '')
    void post(items.value.filter(item => item.id === id))
  }

  let shownPath = ''
  watch([items, loading], () => {
    const root = list.value
    if (root && !loading.value && items.value.length && shownPath !== route.fullPath) {
      shownPath = route.fullPath
      const position = window.history.state?.noticePosition
      if (position?.path === shownPath && position.user === userInfo?.value?.id) {
        const card = root.querySelector<HTMLElement>(`article[data-notice-id="${Number(position.id)}"]`)
        if (card) root.scrollTop += card.getBoundingClientRect().top - root.getBoundingClientRect().top - position.offset
        else root.scrollTop = position.top
      } else {
        root.scrollTop = 0
      }
    }
    schedule()
  }, { flush: 'post' })

  document.addEventListener('visibilitychange', schedule)
  window.addEventListener('resize', schedule)
  onUnmounted(() => {
    active = false
    clearTimeout(timer)
    document.removeEventListener('visibilitychange', schedule)
    window.removeEventListener('resize', schedule)
  })
  return { schedule, openNotice, markPageRead: () => post(items.value) }
}
