import { afterEach, beforeEach, expect, it, vi } from 'vitest'

const startup = vi.hoisted(() => ({
  isReady: vi.fn(),
  mount: vi.fn(),
  statistics: vi.fn(),
  init: vi.fn(),
  record: vi.fn(),
}))
vi.mock('@/App.vue', () => ({ default: {} }))
vi.mock('vue', async importOriginal => ({
  ...await importOriginal<typeof import('vue')>(),
  createApp: () => ({ use: vi.fn(), mount: startup.mount }),
}))
vi.mock('@/router/Router', () => ({ default: { isReady: startup.isReady, onError: vi.fn(), afterEach: vi.fn() } }))
vi.mock('@/lib/siteStartup', () => ({ loadSiteConfigWithRetry: vi.fn() }))
vi.mock('@/lib/analytics', () => ({ initializeStatistics: startup.statistics }))
vi.mock('@/lib/monitoring', () => ({ initializeMonitoring: startup.init }))

beforeEach(() => {
  vi.resetModules()
  vi.stubEnv('PROD', true)
  startup.init.mockReturnValue(startup.record)
})

afterEach(() => {
  vi.unstubAllEnvs()
  vi.clearAllMocks()
  history.replaceState({}, '', '/')
})

it.each([['/', false], ['/manage', true], ['/manage/uploads', true], ['/Manage/monitoring', true]] as const)(
  'skips monitoring and statistics on %s with PROD=%s', async (path, prod) => {
    history.replaceState({}, '', path)
    vi.stubEnv('PROD', prod)
    await vi.importActual('./main.js')
    await vi.waitFor(() => expect(startup.mount).toHaveBeenCalledOnce())
    expect(startup.init).not.toHaveBeenCalled()
    expect(startup.statistics).not.toHaveBeenCalled()
  },
)

it('installs monitoring before mount and records load after Vue has rendered', async () => {
  await vi.importActual('./main.js')
  await vi.waitFor(() => expect(startup.record).toHaveBeenCalledOnce())
  expect(startup.init).toHaveBeenCalledBefore(startup.mount)
  expect(startup.mount).toHaveBeenCalledBefore(startup.record)
})

it('continues mounting if monitoring is unavailable', async () => {
  startup.init.mockImplementationOnce(() => { throw new Error() })
  await vi.importActual('./main.js')
  await vi.waitFor(() => expect(startup.mount).toHaveBeenCalledOnce())
})
