import { expect, it, vi } from 'vitest'
import { createApp, nextTick } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import { close, flush, getActiveSpan, startInactiveSpan } from '@sentry/vue'
import { initializeSentry } from './sentry'
import { startDirectoryRender } from './pagePerformance'

// Exercise the installed SDK, including its envelope headers. Replace only
// transport and sampling so no telemetry leaves the test process.
const envelopes: string[] = []
vi.mock('@sentry/vue', async importOriginal => {
  const sdk = await importOriginal<typeof import('@sentry/vue')>()
  return {
    ...sdk,
    init: (options: Parameters<typeof sdk.init>[0]) => sdk.init({
      ...options,
      tracesSampleRate: 1,
      transport: () => ({
        send: async envelope => { envelopes.push(JSON.stringify(envelope)); return { statusCode: 200 } },
        flush: async () => true,
      }),
    }),
  }
})

it('attaches DOM readiness to the SDK page traces without leaking paths or selectors', async () => {
  window.history.replaceState({}, '', '/disk/secret.pdf?q=secret')
  const component = { render: () => null }
  const router = createRouter({
    history: createMemoryHistory(), routes: [{ path: '/:path(.*)*', component }],
  })
  await router.push('/disk/secret.pdf?q=secret')
  const app = createApp(component).use(router)
  try {
    initializeSentry(app, 'https://test@example.invalid/1')
    app.mount(document.createElement('div'))
    startDirectoryRender()('bootstrap')
    getActiveSpan()?.end()
    await router.push('/disk/secret-folder')
    await nextTick()
    startDirectoryRender()('api')
    getActiveSpan()?.end()
    // INP can be emitted as a standalone span, outside of a navigation.
    startInactiveSpan({
      name: 'button[aria-label=secret]', op: 'ui.interaction.click',
      experimental: { standalone: true },
    }).end()
    await flush()
    const payload = envelopes.join('\n')
    expect(payload).toContain('directory_dom_bootstrap')
    expect(payload).toContain('directory_dom_api')
    expect(payload).toContain('route_dom_ready')
    expect(payload).toContain('ui.interaction.click')
    expect(payload).not.toContain('secret')
  } finally {
    app.unmount()
    await close()
    window.history.replaceState({}, '', '/')
  }
})
