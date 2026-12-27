import { api } from '@/lib/requests'
import type { APISearch, ResourceSearchResult } from '@/types/api/search/search'
import type { SearchType } from './enums'

type Result = APISearch['response']['search_result'][number]
type Row = { item: Result; page: number; key: string | number }
export type SearchResults = {
  rows: Row[]
  firstPage: number
  lastPage: number
  totalPages: number
  totalCount: number
}
export type SearchContext = {
  keyword: string
  tab: SearchType
  kind: 'file' | 'directory'
}

function pageResults(items: Result[], page: number, totalPages: number, totalCount: number): SearchResults {
  return {
    firstPage: page, lastPage: page, totalPages, totalCount,
    rows: items.map(item => ({
      item, page, key: 'path' in item ? `${item.path}/${item.name}` : item.id,
    })),
  }
}

export async function fetchSearchPage(
  { keyword, tab, kind }: SearchContext, path: string, page: number, signal: AbortSignal,
): Promise<SearchResults> {
  if (tab === 'resource') {
    const response = await api.get({
      url: '/api/resources/search/',
      query: { q: keyword, path, page, type: kind, ...(page > 1 ? { clamp_page: true } : {}) },
      options: { signal },
    })
    if (response.status !== 200) throw new Error(response.errors?.[0]?.err_msg || '资料搜索暂时不可用，请重试。')
    const data = response.content
    const rows = data.entries.map<ResourceSearchResult>(entry => ({
      name: entry.name, path: entry.path.slice(0, entry.path.lastIndexOf('/')) || '/',
      size: entry.size || 0, type: entry.type === 'directory' ? 'dir' : 'file', url: '/disk',
    }))
    return pageResults(rows, data.page, Math.ceil(data.total_count / data.page_size), data.total_count)
  }
  const response = await api.post({
    url: '/api/search/', query: { keyword, type: tab, current_page: page, page_size: 10 },
    options: { signal },
  })
  if (response.status !== 200) throw new Error(response.errors?.[0]?.err_msg || '搜索暂时不可用，请重试。')
  const data = response.content
  return pageResults(data.search_result, data.current_page || page, data.total_pages, data.total_count ?? data.search_result.length)
}

export function mergePage(current: SearchResults, incoming: SearchResults, requestedPage: number): SearchResults {
  // The server can clamp an out-of-range request after results are deleted.
  if (incoming.firstPage !== requestedPage || current.firstPage > incoming.totalPages) return incoming
  // Rows can move between pages. Keep the latest data and its source page together.
  const fresh = new Map(incoming.rows.map(row => [row.key, row]))
  const retained = current.rows.filter(row => row.page <= incoming.totalPages && !fresh.has(row.key))
  return {
    ...incoming,
    firstPage: Math.min(current.firstPage, requestedPage),
    lastPage: Math.min(incoming.totalPages, Math.max(current.lastPage, requestedPage)),
    rows: requestedPage < current.firstPage
      ? [...fresh.values(), ...retained] : [...retained, ...fresh.values()],
  }
}
