import type { RouteLocationNormalizedLoaded, Router } from 'vue-router'

export type ActionTokenPurpose = 'password-reset' | 'account-activation' | 'college-email-bind'

const actionTokens = new Map<ActionTokenPurpose, string>()

export const rememberActionToken = (purpose: ActionTokenPurpose, token: string): void => {
  actionTokens.set(purpose, token)
}

const purposeForPath = (pathname: string): ActionTokenPurpose | null => {
  const normalizedPath = pathname.replace(/\/+$/, '')
  if (normalizedPath === '/user/forget-password') return 'password-reset'
  if (normalizedPath === '/user/activate') return 'account-activation'
  if (normalizedPath === '/user/bind-college-email' || normalizedPath === '/user/bind-college-mail') {
    return 'college-email-bind'
  }
  return null
}

export const captureActionTokenFromUrl = (): void => {
  const purpose = purposeForPath(window.location.pathname)
  if (!purpose) return

  const url = new URL(window.location.href)
  const hashParams = new URLSearchParams(url.hash.replace(/^#/, ''))
  const token = hashParams.get('token') || url.searchParams.get('token')
  if (!token) return

  rememberActionToken(purpose, token)
  url.searchParams.delete('token')
  hashParams.delete('token')
  url.hash = hashParams.toString() ? `#${hashParams.toString()}` : ''
  window.history.replaceState(
    window.history.state,
    '',
    `${url.pathname}${url.search}${url.hash}`,
  )
}

export const getActionToken = (
  purpose: ActionTokenPurpose,
  fallback?: unknown,
): string => {
  const capturedToken = actionTokens.get(purpose)
  if (capturedToken) return capturedToken
  return typeof fallback === 'string' ? fallback : ''
}

export const clearActionToken = (purpose: ActionTokenPurpose): void => {
  actionTokens.delete(purpose)
}

export const routeActionToken = (route: RouteLocationNormalizedLoaded) =>
  new URLSearchParams(route.hash.slice(1)).get('token')
  || (typeof route.query.token === 'string' ? route.query.token : '')

export async function removeRouteToken(route: RouteLocationNormalizedLoaded, router: Router) {
  const query = { ...route.query }
  const hadQueryToken = Object.prototype.hasOwnProperty.call(query, 'token')
  delete query.token
  const hashParams = new URLSearchParams(route.hash.replace(/^#/, ''))
  const hadHashToken = hashParams.has('token')
  if (hadHashToken) hashParams.delete('token')
  const hash = hadHashToken ? hashParams.toString() ? `#${hashParams.toString()}` : '' : route.hash
  if (hadQueryToken || hadHashToken) await router.replace({ path: route.path, query, hash })
}
