import { REQUEST_TIMEOUT_MS } from './requestSignal'
import { loadInitialProfile } from './useUser'

const checkLoginStatus = async ({ initial = false } = {}): Promise<boolean> => {
  if (initial) return loadInitialProfile()
  const response = await fetch('/api/user/profile/', { credentials: 'include', signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) })
  if (response.status === 401) return false
  if (!response.ok) throw new Error('暂时无法确认登录状态，请重试')
  return true
}

export { checkLoginStatus }
