import { describe, expect, it } from 'vitest'
import { createApp, h, type VNode } from 'vue'
import ReviewPlainText from './ReviewPlainText.vue'
import SearchHighlight from './SearchHighlight.vue'

function render(node: VNode) {
  const host = document.createElement('div')
  const app = createApp({ render: () => node })
  app.mount(host)
  try {
    return {
      text: host.textContent,
      highlighted: Array.from(host.querySelectorAll('mark'), mark => mark.textContent),
    }
  } finally {
    app.unmount()
  }
}

describe('catalogue search highlights', () => {
  it('uses code point offsets for teachers, courses and emoji', () => {
    const text = '📚重庆 𠮷野家'
    expect(render(h(SearchHighlight, { text, highlightRanges: [[1, 3], [4, 5]] })))
      .toEqual({ text, highlighted: ['重庆', '𠮷'] })
  })

  it('uses the same offsets after decoding entities and replacing review images', () => {
    const content = '<p>📚&amp;<IMG src="/abc"><strong>重庆</strong>银行</p>'
    expect(render(h(ReviewPlainText, { content, highlightRanges: [[7, 9]] })))
      .toEqual({ text: '📚&[图片]\n重庆银行', highlighted: ['重庆'] })
  })

  it('keeps the original text for absent or clipped highlights', () => {
    const text = '📚书'
    expect(render(h(SearchHighlight, { text }))).toEqual({ text, highlighted: [] })
    expect(render(h(SearchHighlight, { text, highlightRanges: [[-10, 1], [0, 15]] })))
      .toEqual({ text, highlighted: ['📚', '书'] })
  })
})
