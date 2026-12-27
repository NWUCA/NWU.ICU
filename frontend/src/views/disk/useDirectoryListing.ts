import { computed, ref, type Ref } from 'vue'
import type { ResourceContents, ResourceEntry } from '@/lib/resourceBrowser'

export type SortKey = 'name' | 'modified' | 'size'

function orderLocal(entries: ResourceEntry[], key: SortKey, ascending: boolean, natural: boolean) {
  if (natural && key === 'name' && ascending) return entries
  const ordered = [...entries]
  if (!natural) {
    // Legacy responses predate natural name ordering and page_size.
    const collator = new Intl.Collator('zh-CN', { numeric: true, sensitivity: 'base' })
    ordered.sort((a, b) => collator.compare(a.name, b.name))
  }
  if (key === 'name' && !ascending) ordered.reverse()
  const direction = ascending ? 1 : -1
  return ordered.sort((a, b) => {
    if (a.type !== b.type) return a.type === 'directory' ? -1 : 1
    if (key === 'modified') {
      const left = a.modified_at || '', right = b.modified_at || ''
      return direction * (left < right ? -1 : left > right ? 1 : 0)
    }
    if (key === 'size') return direction * ((a.size ?? 0) - (b.size ?? 0))
    return 0
  })
}

export function useDirectoryListing(contents: Ref<ResourceContents | null>, path: Ref<string>) {
  const sort = ref<SortKey>('name')
  const sortDirection = ref<'asc' | 'desc'>('asc')
  const page = ref(1)
  const params = computed(() => ({
    path: path.value, page: String(page.value), sort: sort.value, direction: sortDirection.value,
  }))
  const browseUrl = computed(() => `/api/resources/browse/?${new URLSearchParams({ ...params.value, paged: '1' })}`)
  const serverPaged = computed(() => contents.value?.total_count != null)
  const entries = computed(() => (contents.value?.entries || []).filter(entry => entry.name.toLowerCase() !== 'readme.md'))
  const directoryCount = computed(() => contents.value?.directory_count ?? entries.value.filter(entry => entry.type === 'directory').length)
  const total = computed(() => contents.value?.total_count ?? entries.value.length)
  const fileCount = computed(() => total.value - directoryCount.value)
  const pageSize = computed(() => contents.value?.page_size || 100)
  const ordered = computed(() => serverPaged.value ? entries.value
    : orderLocal(entries.value, sort.value, sortDirection.value === 'asc', !!contents.value?.page_size))
  const currentEntries = computed(() => {
    // A server page is already sorted across the entire directory and sliced.
    if (serverPaged.value || total.value <= pageSize.value) return ordered.value
    const start = (Math.min(page.value, Math.ceil(total.value / pageSize.value)) - 1) * pageSize.value
    return ordered.value.slice(start, start + pageSize.value)
  })
  return { sort, sortDirection, page, params, browseUrl, serverPaged, entries, directoryCount, fileCount, total, pageSize, currentEntries }
}
