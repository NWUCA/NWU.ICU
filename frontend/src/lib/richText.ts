import createDOMPurify from 'dompurify'
import { hasUnsafeUrlCharacters, toSafeExternalUrl } from './security'

const purifier = createDOMPurify(window)
const richTextPurifier = createDOMPurify(window)
richTextPurifier.addHook('uponSanitizeAttribute', (node, attr) => {
  if (attr.attrName !== 'style') return
  const alignment = /^text-align:\s*(left|right|center|justify)\s*;?$/i.exec(attr.attrValue.trim())
  if (/^(P|H[1-6])$/.test(node.nodeName) && alignment) {
    attr.attrValue = 'text-align: ' + alignment[1].toLowerCase() + ';'
  } else {
    attr.keepAttr = false
  }
})

export const sanitizeMarkdown = async (markdown: string): Promise<string> => {
  const { marked } = await import('marked')
  const html = await marked.parse(markdown || '')
  return purifier.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['audio', 'button', 'embed', 'form', 'iframe', 'img', 'input', 'object', 'source', 'style', 'template', 'track', 'video'],
    FORBID_ATTR: ['style', 'srcset', 'poster', 'background'],
  })
}

export const sanitizeUserRichText = (html: string): string => {
  const sanitized = richTextPurifier.sanitize(html || '', {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['audio', 'embed', 'form', 'iframe', 'input', 'object', 'source', 'style', 'template', 'track', 'video'],
    FORBID_ATTR: ['srcset', 'poster', 'background'],
  })
  const documentNode = new DOMParser().parseFromString(sanitized, 'text/html')

  restrictImages(documentNode)

  for (const link of documentNode.querySelectorAll('a')) {
    try {
      const target = new URL(link.getAttribute('href') || '', window.location.origin)
      if (!['https:', 'http:'].includes(target.protocol)) link.removeAttribute('href')
      link.setAttribute('rel', 'noopener noreferrer')
    } catch {
      link.removeAttribute('href')
    }
  }

  return documentNode.body.innerHTML
}

function restrictImages(root: ParentNode) {
  for (const image of root.querySelectorAll('img')) {
    try {
      const source = new URL(image.getAttribute('src') || '', window.location.origin)
      if (source.origin !== window.location.origin || !source.pathname.startsWith('/api/download/')) {
        image.replaceWith('[外部图片已移除]')
      } else {
        image.setAttribute('src', `${source.pathname}${source.search}`)
      }
    } catch {
      image.remove()
    }
  }
}

// Review and draft HTML is untrusted. The read-only view has no editor schema
// to discard unsupported nodes, and must never insert the original markup.
export function readOnlyRichText(html: string): DocumentFragment {
  const fragment = richTextPurifier.sanitize(html || '', {
    RETURN_DOM_FRAGMENT: true,
    ALLOWED_TAGS: [
      'p', 'br', 'hr', 'div', 'span', 'strong', 'b', 'em', 'i', 's', 'del', 'strike', 'u',
      'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'blockquote', 'pre', 'code', 'ol', 'ul', 'li',
      'a', 'img', 'table', 'thead', 'tbody', 'tfoot', 'tr', 'th', 'td',
    ],
    ALLOWED_ATTR: ['href', 'src', 'alt', 'title', 'style', 'start', 'colspan', 'rowspan', 'colwidth'],
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: false,
  }) ?? document.createDocumentFragment()
  restrictImages(fragment)
  for (const link of fragment.querySelectorAll('a')) {
    const href = link.getAttribute('href')
    if (!href || hasUnsafeUrlCharacters(href) || !toSafeExternalUrl(href)) {
      link.replaceWith(...Array.from(link.childNodes))
      continue
    }
    link.setAttribute('rel', 'noopener noreferrer')
  }
  for (const table of fragment.querySelectorAll('table')) {
    const wrapper = document.createElement('div')
    wrapper.className = 'tableWrapper'
    table.replaceWith(wrapper)
    wrapper.append(table)
    restoreColumnWidths(table)
  }
  return fragment
}

// Tiptap stores each column width on the first row, including merged cells.
// Rebuild the column group from numbers only, never from supplied CSS.
function restoreColumnWidths(table: HTMLTableElement) {
  const row = table.rows[0]
  if (!row) return
  const group = document.createElement('colgroup')
  const minWidth = 25
  let total = 0
  let fixed = true
  for (const cell of row.cells) {
    const widths = cell.getAttribute('colwidth')?.split(',').map(Number)
    if (widths?.length !== cell.colSpan) {
      const col = document.createElement('col')
      col.span = cell.colSpan
      group.append(col)
      total += cell.colSpan * minWidth
      fixed = false
      continue
    }
    for (const width of widths) {
      const col = document.createElement('col')
      if (Number.isInteger(width) && width > 0 && width <= 4096) {
        col.style.width = Math.max(width, minWidth) + 'px'
        total += Math.max(width, minWidth)
      } else {
        total += minWidth
        fixed = false
      }
      group.append(col)
    }
  }
  table.prepend(group)
  table.style[fixed ? 'width' : 'minWidth'] = total + 'px'
}
