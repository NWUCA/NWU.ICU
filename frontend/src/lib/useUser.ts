import { ref, onMounted, onUnmounted, readonly } from 'vue'
import { api } from '@/lib/requests'
import { setRequestIdentity } from './requestIdentity'
import { useVisiblePolling } from './useVisiblePolling'
import { APIUserProfile } from '@/types/api/user/profilePage'
import { APIUnreadMessageCount } from '@/types/api/messages/messages'

type UserProfile = Omit<APIUserProfile['response'], 'is_me'> & {unread: APIUnreadMessageCount['response']}

const userInfo = ref<UserProfile | null>(null)
const isLoggedIn = ref(false)
const isLoading = ref(false)
const profileError = ref('')
let unreadRequestVersion = 0
let sessionVersion = 0
let profileRequestVersion = 0
let pendingProfile: { session: number; promise: Promise<boolean | undefined> } | undefined
let initialProfile: { session: number; invalidated: boolean } | undefined
let unreadPending = false
let lastUnreadRefresh = -Infinity

const resetUnread = () => {
  unreadRequestVersion += 1
  unreadPending = false
  lastUnreadRefresh = -Infinity
}

const login = (data: UserProfile) => {
  setRequestIdentity(data.id)
  sessionVersion += 1
  profileError.value = ''
  resetUnread()
  userInfo.value = data
  isLoggedIn.value = true
}

const logout = () => {
  setRequestIdentity(0)
  sessionVersion += 1
  profileError.value = ''
  resetUnread()
  userInfo.value = null
  isLoggedIn.value = false
}

const fetchUnreadCount = async ({ background = false } = {}) => {
  if (!isLoggedIn.value || !userInfo.value) return
  // Tab visibility and window focus often fire together. Explicit read actions
  // must still be able to supersede an older poll.
  if (background && (document.hidden || unreadPending || performance.now() - lastUnreadRefresh < 1000)) return
  const version = ++unreadRequestVersion
  const userId = userInfo.value.id
  unreadPending = true
  try {
    const response = await api.get({ url: '/api/message/unread/' })
    if (version !== unreadRequestVersion || userInfo.value?.id !== userId) return
    if (response.status === 200) {
      lastUnreadRefresh = performance.now()
      userInfo.value = { ...userInfo.value, unread: response.content }
    }
  } catch (error) {
    console.error('Error fetching unread messages:', error)
  } finally {
    if (version === unreadRequestVersion) unreadPending = false
  }
}

// Profile loading already refreshes the badge on mount, focus and resume.
// The message center has its own faster poll while open.
export function useUnreadBadge(inMessageCenter: () => boolean) {
  useVisiblePolling(() => {
    if (!inMessageCenter()) void fetchUnreadCount({ background: true })
  }, 60_000, { immediate: false })
}

const refreshProfile = async () => {
  isLoading.value = true
  profileError.value = ''
  const session = sessionVersion
  const requestVersion = ++profileRequestVersion
  const unreadVersion = unreadRequestVersion
  try {
    const profile = await api.get({ url: '/api/user/profile/' })
    if (session !== sessionVersion || requestVersion !== profileRequestVersion) return
    if (profile.status === 401) {
      logout()
      return false
    }
    if (profile.status !== 200 || !Number.isSafeInteger(profile.content?.id) || profile.content.id <= 0) {
      throw new Error('profile unavailable')
    }
    const sameUser = userInfo.value?.id === profile.content.id
    if (!sameUser) resetUnread()
    setRequestIdentity(profile.content.id)
    const previousCounts = sameUser ? userInfo.value?.unread : undefined
    userInfo.value = {
      ...profile.content,
      unread: previousCounts ?? { unread: { user: 0, reply: 0, like: 0, system: 0 }, total: 0 },
    }
    isLoggedIn.value = true
    if (!sameUser || unreadVersion === unreadRequestVersion) {
      void fetchUnreadCount({ background: true })
    }
    return true
  } catch (error) {
    console.error('Error fetching user info:', error)
    if (session === sessionVersion && requestVersion === profileRequestVersion) profileError.value = '个人资料加载失败，请重试'
  } finally {
    if (requestVersion === profileRequestVersion) isLoading.value = false
  }
}

const fetchUserInfo = (force = false) => {
  if (!force && pendingProfile?.session === sessionVersion) return pendingProfile.promise
  initialProfile = undefined
  const session = sessionVersion
  const promise = refreshProfile().finally(() => {
    if (pendingProfile?.promise === promise) pendingProfile = undefined
  })
  pendingProfile = { session, promise }
  return promise
}

let setupConsumers = 0
const handleWindowFocus = () => {
  if (initialProfile) {
    initialProfile.invalidated = true
    return
  }
  void fetchUserInfo()
}
const handleVisibilityChange = () => {
  if (!document.hidden) handleWindowFocus()
}

function watchSession() {
  window.addEventListener('focus', handleWindowFocus)
  window.addEventListener('account-changed', handleWindowFocus)
  document.addEventListener('visibilitychange', handleVisibilityChange)
}

function unwatchSession() {
  window.removeEventListener('focus', handleWindowFocus)
  window.removeEventListener('account-changed', handleWindowFocus)
  document.removeEventListener('visibilitychange', handleVisibilityChange)
}

// Another tab can switch accounts while the guard or the lazy route is loading.
// Keep listening through the handoff to the first mounted consumer.
export async function loadInitialProfile() {
  const pending = fetchUserInfo()
  initialProfile = { session: sessionVersion, invalidated: false }
  watchSession()
  const signedIn = await pending
  if (!signedIn) {
    initialProfile = undefined
    if (!setupConsumers) unwatchSession()
  }
  if (signedIn === undefined) throw new Error('暂时无法确认登录状态，请重试')
  return signedIn
}

export function useUser(setup: boolean = true) {
  if (setup) {
    // Discard the stale account before the first render, even if revalidation fails.
    if (initialProfile?.invalidated && initialProfile.session === sessionVersion) logout()
    onMounted(() => {
      setupConsumers += 1
      if (setupConsumers === 1) {
        if (initialProfile?.session !== sessionVersion) void fetchUserInfo()
        initialProfile = undefined
        watchSession()
      }
    })

    onUnmounted(() => {
      setupConsumers = Math.max(0, setupConsumers - 1)
      if (setupConsumers === 0) unwatchSession()
    })
  }

  return {
    userInfo: readonly(userInfo),
    isLoggedIn: readonly(isLoggedIn),
    isLoading: readonly(isLoading),
    profileError: readonly(profileError),
    fetchUserInfo,
    fetchUnreadCount,
    login,
    logout,
  }
}
