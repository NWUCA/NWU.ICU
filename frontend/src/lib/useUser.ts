import { ref, onMounted, onUnmounted, readonly } from 'vue'
import { api } from '@/lib/requests'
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
let unreadPending = false
let lastUnreadRefresh = -Infinity

const resetUnread = () => {
  unreadRequestVersion += 1
  unreadPending = false
  lastUnreadRefresh = -Infinity
}

const login = (data: UserProfile) => {
  sessionVersion += 1
  profileError.value = ''
  resetUnread()
  userInfo.value = data
  isLoggedIn.value = true
}

const logout = () => {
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

const fetchUserInfo = async () => {
  if (isLoading.value) return
  isLoading.value = true
  profileError.value = ''
  const session = sessionVersion
  const requestVersion = ++profileRequestVersion
  const unreadVersion = unreadRequestVersion
  try {
    const profile = await api.get({ url: '/api/user/profile/' })
    if (session !== sessionVersion) return
    if (profile.status === 401) {
      logout()
      return
    }
    if (profile.status !== 200) throw new Error('profile unavailable')
    const sameUser = userInfo.value?.id === profile.content.id
    if (!sameUser) resetUnread()
    const previousCounts = sameUser ? userInfo.value?.unread : undefined
    userInfo.value = {
      ...profile.content,
      unread: previousCounts ?? { unread: { user: 0, reply: 0, like: 0, system: 0 }, total: 0 },
    }
    isLoggedIn.value = true
    if (!sameUser || unreadVersion === unreadRequestVersion) {
      void fetchUnreadCount({ background: true })
    }
  } catch (error) {
    console.error('Error fetching user info:', error)
    if (session === sessionVersion) profileError.value = '个人资料加载失败，请重试'
  } finally {
    if (requestVersion === profileRequestVersion) isLoading.value = false
  }
}

let setupConsumers = 0
const handleWindowFocus = () => {
  void fetchUserInfo()
}

export function useUser(setup: boolean = true) {
  if (setup) {
    onMounted(() => {
      setupConsumers += 1
      if (setupConsumers === 1) {
        void fetchUserInfo()
        window.addEventListener('focus', handleWindowFocus)
      }
    })

    onUnmounted(() => {
      setupConsumers = Math.max(0, setupConsumers - 1)
      if (setupConsumers === 0) {
        window.removeEventListener('focus', handleWindowFocus)
      }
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
