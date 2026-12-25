const blocks = new Set(['BR', 'HR', 'P', 'DIV', 'LI', 'TD', 'TH', 'TR', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'PRE', 'SECTION', 'ARTICLE'])
const hidden = new Set(['STYLE', 'SCRIPT', 'TEMPLATE', 'IFRAME', 'OBJECT', 'SVG', 'MATH'])

// Mirror community/html.rs::search_text so server highlight offsets land on
// the same characters. Parse inertly to avoid requesting images in snippets.
export const reviewPlainText = (html: string, includeImages = true) => {
  const template = document.createElement('template')
  template.innerHTML = html
  let result = ''
  let boundary = false
  const pending: (Node | null)[] = [template.content]
  while (pending.length) {
    const node = pending.pop()
    if (!node) {
      boundary = true
      continue
    }
    const tag = node.nodeName.toUpperCase()
    if (hidden.has(tag)) continue
    if (node.nodeType === Node.TEXT_NODE || (tag === 'IMG' && includeImages)) {
      if (boundary && result && !result.endsWith('\n')) result += '\n'
      boundary = false
      result += tag === 'IMG' ? '[图片]\n' : node.textContent
      continue
    }
    if (blocks.has(tag)) {
      boundary = true
      pending.push(null)
    }
    for (let child = node.lastChild; child; child = child.previousSibling) pending.push(child)
  }
  return result
}
