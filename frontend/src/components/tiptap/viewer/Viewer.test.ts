import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref, type App } from 'vue'
import Viewer from './Viewer.vue'

let host: HTMLDivElement
let app: App
let resize: () => void
let observed: HTMLElement
const disconnect = vi.fn()
const toggle = vi.fn()
const mount = (html: string, options = {}) => {
  const value = ref(html)
  app = createApp({ render: () => h(Viewer, { value: value.value, onToggle: toggle, ...options }) })
  app.mount(host)
  return value
}

beforeEach(() => {
  host = document.createElement('div')
  document.body.append(host)
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback }
    observe(element: HTMLElement) { observed = element }
    disconnect = disconnect
  })
})

afterEach(() => {
  app.unmount()
  host.remove()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.clearAllMocks()
})

describe('read-only rich text', () => {
  it('renders formatted text, tables and local images without mounting an editor', async () => {
    const value = mount([
      '<h2 style="text-align:right">复习</h2><p><strong>重点</strong> <em>说明</em></p>',
      '<ol start="2"><li>作业</li></ol><pre><code>1 &lt; 2</code></pre>',
      '<table><tbody><tr><th colspan="2" colwidth="80,120">成绩</th></tr>',
      '<tr><td rowspan="2">A</td><td>B</td></tr><tr><td>C</td></tr></tbody></table>',
      '<img src="/api/download/picture/" alt="笔记">',
    ].join(''))
    expect(host.querySelector('.ProseMirror, [contenteditable]')).toBeNull()
    expect(host.querySelector('h2')?.style.textAlign).toBe('right')
    expect(host.querySelector('strong')?.textContent).toBe('重点')
    expect(host.querySelector('ol')?.start).toBe(2)
    expect(host.querySelector('pre code')?.textContent).toBe('1 < 2')
    expect(host.querySelector<HTMLTableCellElement>('.tableWrapper table th')?.colSpan).toBe(2)
    expect(host.querySelector('table')?.style.width).toBe('200px')
    expect([...host.querySelectorAll('col')].map(col => col.style.width)).toEqual(['80px', '120px'])
    expect(host.querySelector('td')?.rowSpan).toBe(2)
    expect(host.querySelector('img')?.getAttribute('src')).toBe('/api/download/picture/')
    value.value = '<p>更新后</p>'
    await nextTick()
    expect(host.textContent).toBe('更新后')
  })

  it('only allows supported rich text and rejects remote images and unsafe links', () => {
    mount([
      '<p class="hidden" id="other" data-x="1" style="text-align:center;position:fixed">正文</p>',
      '<button>按钮</button><input><iframe></iframe><svg></svg><style>p{color:red}</style>',
      '<a href="javascript:void(0)">无效链接</a><img src="https://example.org/1.png">',
      '<img src="/other/"><img src="/api/download/local/" srcset="/other/" onload="noop()">',
    ].join(''))
    expect(host.querySelector('p')?.attributes.length).toBe(0)
    expect(host.querySelector('.viewer button, input, iframe, svg, style, a, [srcset], [onload]')).toBeNull()
    expect(host.textContent).toContain('无效链接')
    expect(host.textContent).toContain('[外部图片已移除]')
    expect(host.querySelectorAll('img')).toHaveLength(1)
    expect(host.querySelector('img')?.getAttribute('src')).toBe('/api/download/local/')
  })

  it.each([
    ['click', 0, 'https://example.org/notes', '继续'],
    ['auxclick', 1, '/api/download/01234567-89ab-cdef-0123-456789abcdef/', '下载附件'],
  ] as const)('requires confirmation on nested link %s', async (type, button, href, action) => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    mount(`<a href="${href}" target="_blank" download><b>参考资料</b></a>`)
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, button })
    host.querySelector('b')!.dispatchEvent(event)
    expect(event.defaultPrevented).toBe(true)
    expect(open).not.toHaveBeenCalled()
    const dialog = () => document.querySelector('[role="dialog"]')
    await vi.waitFor(() => expect(dialog()?.textContent).toContain(new URL(href, window.location.origin).href))
    const buttons = dialog()!.querySelectorAll('button')
    Array.from(buttons).find(b => b.textContent?.trim() === action)!.click()
    expect(open).toHaveBeenCalledExactlyOnceWith(new URL(href, window.location.origin).href, '_blank', 'noopener,noreferrer')
  })

  it('updates expansion after layout changes and disconnects when disabled', async () => {
    const needExpand = ref(true)
    app = createApp({ render: () => h(Viewer, { value: '<p>长文</p>', needExpand: needExpand.value }) })
    app.mount(host)
    Object.defineProperty(observed, 'scrollHeight', { value: 300 })
    resize()
    await nextTick()
    const button = () => host.querySelector('button')!
    expect(button().textContent).toContain('展开全文')
    button().click()
    await nextTick()
    expect(button().textContent).toContain('收起全文')
    needExpand.value = false
    await nextTick()
    expect(disconnect).toHaveBeenCalledOnce()
    expect(button()).toBeNull()
  })

  it('honors the blog catalog navigation callback', async () => {
    mount('内容', { emitToggle: true, expandButtonText: '查看更多' })
    Object.defineProperty(observed, 'scrollHeight', { value: 300 })
    resize()
    await nextTick()
    host.querySelector('button')!.click()
    expect(toggle).toHaveBeenCalledOnce()
  })
})
