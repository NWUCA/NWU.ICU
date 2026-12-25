import { describe, expect, it } from 'vitest'
import { reviewPlainText } from './reviewPlainText'
import { sanitizeUserRichText } from './richText'

describe('review text and formatting', () => {
  it('preserves the same block boundaries as search while joining inline text', () => {
    const html = '<p>乐队</p><p>长跑<br>偏高</p><ul><li>等数学</li><li>📖<strong>北斗</strong>七星</li></ul><table><tr><td>分</td><td>数</td></tr></table>'
    expect(reviewPlainText(html)).toBe('乐队\n长跑\n偏高\n等数学\n📖北斗七星\n分\n数')
    expect(reviewPlainText('<p>A &lt; B，C &amp; D，5 &gt; 3</p>')).toBe('A < B，C & D，5 > 3')
  })
  it('keeps only supported alignment styles on paragraphs and headings', () => {
    const safe = sanitizeUserRichText('<p style="text-align: center;">标题</p><h2 style="text-align:right">右</h2><span style="text-align:left">左</span><p style="text-align:center;position:fixed">段落</p>')
    expect(safe).toBe('<p style="text-align: center;">标题</p><h2 style="text-align: right;">右</h2><span>左</span><p>段落</p>')
  })
})
