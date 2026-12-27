interface DropSelection {
  readonly remaining: number
  add(file: File, path?: string): void
  unreadable(path: string): void
  limitReached(): void
}

const concurrency = 4

// Snapshot the drop during the browser event. Its data store closes on the first await.
function dropEntries(transfer: DataTransfer, batch: DropSelection) {
  const entries: FileSystemEntry[] = []
  const missing: string[] = []
  for (const item of transfer.items ?? []) {
    if (item.kind && item.kind !== 'file') continue
    const entry = item.webkitGetAsEntry?.()
    if (entry) entries.push(entry)
    else missing.push(item.getAsFile?.()?.name || '拖放项目')
  }
  if (entries.length || !transfer.files.length) missing.forEach(batch.unreadable)
  return entries
}

export async function scanUploadDrop(transfer: DataTransfer, batch: DropSelection, signal: AbortSignal) {
  const entries = dropEntries(transfer, batch)
  if (!entries.length) {
    for (const file of transfer.files) {
      if (!batch.remaining) return batch.limitReached()
      batch.add(file)
    }
    return
  }

  async function visit(items: FileSystemEntry[], parent: string) {
    let index = 0
    while (index < items.length && !signal.aborted) {
      if (!batch.remaining) return batch.limitReached()
      const entry = items[index]
      if (entry.isDirectory) {
        index++
        const path = parent + entry.name
        try {
          const reader = (entry as FileSystemDirectoryEntry).createReader()
          while (!signal.aborted) {
            if (!batch.remaining) return batch.limitReached()
            const children = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject))
            if (!children.length) break
            await visit(children, path + '/')
          }
        } catch {
          batch.unreadable(path)
        }
        continue
      }

      // Never read more files than can still fit. Preserve drop order even when reads
      // finish out of order, so duplicate detection and the first N matches are stable.
      const files = []
      while (files.length < Math.min(concurrency, batch.remaining) && index < items.length && !items[index].isDirectory) {
        const item = items[index++] as FileSystemFileEntry
        files.push(new Promise<File>((resolve, reject) => item.file(resolve, reject))
          .then(file => ({ path: parent + item.name, file }), () => ({ path: parent + item.name, file: null })))
      }
      const results = await Promise.all(files)
      if (signal.aborted) return
      for (const { path, file } of results) {
        if (file) batch.add(file, path)
        else batch.unreadable(path)
      }
    }
  }

  await visit(entries, '')
}
