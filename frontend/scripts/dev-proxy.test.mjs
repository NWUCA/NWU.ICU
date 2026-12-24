import assert from 'node:assert/strict'
import { mkdtempSync, rmdirSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import config from '../vite.config.js'

test('development proxy stays local unless a backend is explicitly configured', (t) => {
  // Evaluate the real Vite config without reading a developer's .env.local.
  const cwd = process.cwd()
  const empty = mkdtempSync(join(tmpdir(), 'vite-proxy-'))
  t.after(() => {
    process.chdir(cwd)
    rmdirSync(empty)
  })
  process.chdir(empty)
  delete process.env.VITE_BACKEND_API_URL
  for (const [value, expected] of [
    [undefined, 'http://127.0.0.1:18000'],
    ['   ', 'http://127.0.0.1:18000'],
    [' http://dev.test:9000 ', 'http://dev.test:9000'],
  ]) {
    if (value !== undefined) process.env.VITE_BACKEND_API_URL = value
    const { proxy } = config({ mode: 'development' }).server
    for (const path of ['/api/user/', '/admin/', '/disk/', '/robots.txt', '/sitemap.xml']) {
      const key = Object.keys(proxy).find(pattern => new RegExp(pattern).test(path))
      assert.equal(proxy[key]?.target, expected, path)
    }
  }
})
