type DirectorySource = 'bootstrap' | 'api'
type DirectoryTiming = (source: DirectorySource, elapsed: number) => void
type CaptureTiming = () => DirectoryTiming | undefined

// The directory view never imports the optional monitoring SDK. Capture a
// destination at the start so a late completion cannot report on another page.
let captureTiming: CaptureTiming | undefined
export function observeDirectoryRender(capture: CaptureTiming) {
  captureTiming = capture
  return () => {
    if (captureTiming === capture) captureTiming = undefined
  }
}

const skip = () => {}
export function startDirectoryRender(): (source: DirectorySource) => void {
  if (!captureTiming || document.hidden) return skip
  const report = captureTiming()
  if (!report) return skip
  const start = performance.now()
  return source => {
    if (!document.hidden) report(source, performance.now() - start)
  }
}
