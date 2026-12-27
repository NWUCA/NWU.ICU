import { createApp } from 'vue'
import App from './App.vue'
import Router from './router/Router'
import '@/style/style.css'
import { captureActionTokenFromUrl } from '@/lib/actionTokens'
import { isManagementPath } from '@/lib/managementRoute'
import { siteConfig } from '@/lib/siteConfig'
import { loadSiteConfigWithRetry } from '@/lib/siteStartup'
import { captureResourceDocument, resourceDocumentKey } from '@/lib/resourceDocument'
import { initializeStatistics } from '@/lib/analytics'

captureActionTokenFromUrl()

async function start() {
  await loadSiteConfigWithRetry(document.querySelector('#app'))
  const app = createApp(App)
  app.use(Router)
  let sentryReady
  if (import.meta.env.PROD && !isManagementPath(window.location.pathname)) {
    initializeStatistics()
    const dsn = siteConfig.sentry_dsn
    if (dsn) {
      sentryReady = import('@/lib/sentry')
        .then(({ initializeSentry }) => initializeSentry(app, dsn))
        .catch(() => console.warn('Sentry 初始化失败。'))
    }
  }

  // Load the initial route in parallel with Vue error handling, before mounting.
  await Promise.all([Router.isReady(), sentryReady])
  const resourceDocument = captureResourceDocument()
  if (resourceDocument) app.provide(resourceDocumentKey, resourceDocument)
  app.mount('#app')
}

start().catch(() => {
  document.querySelector('[data-site-loading]')?.remove()
  const error = document.createElement('p')
  error.setAttribute('role', 'alert')
  error.textContent = '页面启动失败。'
  document.querySelector('#app')?.prepend(error)
})
