import { createApp } from 'vue'
import App from './App.vue'
import Router from './router/Router'
import '@/style/style.css'
import { captureActionTokenFromUrl } from '@/lib/actionTokens'
import { isManagementPath } from '@/lib/managementRoute'
import { initializeMonitoring } from '@/lib/monitoring'
import { waitForRoute } from '@/lib/assetRetry'
import { loadSiteConfigWithRetry } from '@/lib/siteStartup'
import { captureResourceDocument, resourceDocumentKey } from '@/lib/resourceDocument'
import { initializeStatistics } from '@/lib/analytics'

captureActionTokenFromUrl()

async function start() {
  await loadSiteConfigWithRetry(document.querySelector('#app'))
  const app = createApp(App)
  app.use(Router)
  let recordLoad
  if (import.meta.env.PROD && !isManagementPath(window.location.pathname)) {
    initializeStatistics()
    try { recordLoad = initializeMonitoring(app, Router) } catch { /* Optional diagnostics. */ }
  }

  await waitForRoute(Router)
  const resourceDocument = captureResourceDocument()
  if (resourceDocument) app.provide(resourceDocumentKey, resourceDocument)
  app.mount('#app')
  recordLoad?.()
}

start().catch(() => {
  document.querySelector('[data-site-loading]')?.remove()
  const error = document.createElement('p')
  error.setAttribute('role', 'alert')
  error.textContent = '页面启动失败。'
  document.querySelector('#app')?.prepend(error)
})
