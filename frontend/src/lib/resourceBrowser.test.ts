import { describe, expect, it } from 'vitest'
import { isResourceImage, newResourceTransferUrl, resourceFileUrl, resourcePageUrl } from './resourceBrowser'
import { renderResourceReadme } from './resourceReadme'

describe('resource URLs and Markdown', () => {
  it('keeps each native download action separate without changing the shared resource URL', () => {
    const path = '/课程/A #1.pdf'
    const first = new URL(newResourceTransferUrl(path), 'https://nwu.icu')
    const second = new URL(newResourceTransferUrl(path), first)
    expect(first.searchParams.get('path')).toBe(path)
    expect(first.searchParams.get('dl')).toMatch(/^[a-f0-9]{32}$/)
    expect(second.searchParams.get('dl')).not.toBe(first.searchParams.get('dl'))
    expect(resourceFileUrl(path)).not.toContain('&dl=')
  })
  it('round-trips Chinese filenames with hashes, percent signs and ampersands', () => {
    const path = '/课程.2026/试卷 #1% &答案.pdf'
    expect(decodeURIComponent(resourcePageUrl(path).slice(5))).toBe(path)
    expect(new URL(resourceFileUrl(path), 'https://nwu.icu').searchParams.get('path')).toBe(path)
  })
  it('offers AVIF files as downloads without requesting an automatic preview', async () => {
    expect(isResourceImage('/example.AVIF')).toBe(false)
    const html = await renderResourceReadme('![图片](example.avif) [下载](example.avif)', '/')
    const doc = new DOMParser().parseFromString(html, 'text/html')
    expect(doc.querySelector('img[src]')).toBeNull()
    expect(doc.querySelector('a')?.getAttribute('href')).toBe('/disk/example.avif')
  })
  it('renders Markdown and removes executable HTML', async () => {
    const html = await renderResourceReadme('# 说明\n\n**加粗**<script>alert(1)</script><img src="javascript:alert(1)" onerror="alert(1)"><iframe src="/api"></iframe>', '/')
    expect(html).toContain('<h1>说明</h1>')
    expect(html).toContain('<strong>加粗</strong>')
    expect(html).not.toMatch(/<script|<iframe|onerror|javascript:/)
  })
  it('resolves relative file, folder and image paths within the current directory', async () => {
    const html = await renderResourceReadme('[文件](试卷.pdf)\n\n[上级](../英语/)\n\n![示意](图片.png)', '/课程')
    const doc = new DOMParser().parseFromString(html, 'text/html')
    expect(doc.querySelector('a')?.getAttribute('href')).toBe(resourcePageUrl('/课程/试卷.pdf'))
    expect(doc.querySelectorAll('a')[1].getAttribute('href')).toBe(resourcePageUrl('/英语/'))
    expect(doc.querySelector('img')?.getAttribute('src')).toBe(resourceFileUrl('/课程/图片.png', true) + '&thumbnail=1')
  })
  it('keeps non-images and alternative media sources from fetching attachments on page load', async () => {
    const html = await renderResourceReadme(
      '![文档](a.pdf) <video poster="/api/resources/file/?path=x"><source src="a.mp4"></video>' +
      `<img src="${window.location.origin}/api/resources/file/?path=/big.jpg&inline=1&dl=x" />`, '/',
    )
    const doc = new DOMParser().parseFromString(html, 'text/html')
    expect(doc.querySelector('video, source')).toBeNull()
    expect(doc.querySelectorAll('img[src]')).toHaveLength(1)
    expect(doc.querySelector('img[src]')?.getAttribute('src')).toBe(resourceFileUrl('/big.jpg', true) + '&thumbnail=1')
  })
  it('defers only local images and discards authorization hints supplied by Markdown', async () => {
    const html = await renderResourceReadme(
      '![local](图.png) ![external](https://example.org/p.png) <img data-resource-path="/forged.png" srcset="/other.png 2x">',
      '/课程', true,
    )
    const images = new DOMParser().parseFromString(html, 'text/html').querySelectorAll('img')
    expect(images[0].getAttribute('data-resource-path')).toBe('/课程/图.png')
    expect(images[0].hasAttribute('src')).toBe(false)
    expect(images[1].getAttribute('src')).toBe('https://example.org/p.png')
    expect(images[2].hasAttribute('data-resource-path')).toBe(false)
    expect(images[2].hasAttribute('srcset')).toBe(false)
  })
  it('keeps external links safe and prevents exposing README as a file', async () => {
    const html = await renderResourceReadme('[外链](https://example.com) [隐藏](README.md)', '/')
    const links = new DOMParser().parseFromString(html, 'text/html').querySelectorAll('a')
    expect(links[0].getAttribute('rel')).toBe('noopener noreferrer')
    expect(links[1].hasAttribute('href')).toBe(false)
  })
})
