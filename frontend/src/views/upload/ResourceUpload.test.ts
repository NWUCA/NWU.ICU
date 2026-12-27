import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import ResourceUpload from './ResourceUpload.vue'
import { api } from '@/lib/requests'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'
import { requestCaptchaProof } from '@/lib/captchaChallenge'
import { setRequestIdentity } from '@/lib/requestIdentity'

vi.mock('@/lib/captchaChallenge', () => ({ requestCaptchaProof: vi.fn() }))

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn(), put: vi.fn() } }))
vi.mock('@/lib/useShadcnToast', () => ({
  useShadcnToast: () => ({ error: vi.fn(), info: vi.fn(), success: vi.fn(), warning: vi.fn() }),
}))
vi.mock('@/components/common/ShadcnModal.vue', () => ({
  default: {
    props: ['show', 'maskClosable', 'closeOnEsc', 'title'],
    emits: ['update:show'],
    setup: (props: { show: boolean }, context: any) => () => props.show ? context.slots.default?.() : null,
  },
}))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => h('time') } }))

const flush = async () => {
  for (let index = 0; index < 15; index += 1) {
    await Promise.resolve()
    await nextTick()
  }
}

const makeRequest = (
  id: number,
  status: ResourceUploadRequest['status'],
  targetPath: string,
  createdAt: string,
): ResourceUploadRequest => ({
  id,
  uploaded_by: { id: 1, username: 'tester', nickname: 'Tester' },
  target_path: targetPath,
  creates_new_folder: false,
  status,
  total_size: 1024,
  total_size_display: '1 KB',
  files: [{
    id: id * 10,
    original_name: '资料.pdf',
    relative_path: '资料.pdf',
    size: 1024,
    size_display: '1 KB',
    published_path: `${targetPath}/资料.pdf`,
    published_at: status === 'approved' ? createdAt : null,
  }],
  created_at: createdAt,
  updated_at: createdAt,
  revision: 1,
  reviewed_at: status === 'approved' || status === 'rejected' ? createdAt : null,
  reviewed_by: null,
  rejection_reason: status === 'rejected' ? '目录不合适' : '',
  publish_error: status === 'publish_failed' ? '同步失败' : '',
  files_deleted_at: null,
  files_expires_at: null,
  can_edit: status === 'pending' || status === 'rejected',
  resource_url: status === 'approved' ? 'https://example.com/resource' : null,
})

const file = (name = '资料.pdf') => new File(['content'], name, { type: 'application/pdf' })

const setInputFiles = (input: HTMLInputElement, files: File[]) => {
  Object.defineProperty(input, 'files', { configurable: true, value: files })
  input.dispatchEvent(new Event('change', { bubbles: true }))
}

let app: App | undefined
let container: HTMLDivElement

const mockApi = (
  history: ResourceUploadRequest[] = [],
  quota = { limit: 1024 ** 3, used: 0, remaining: 1024 ** 3 },
  anonymous = false,
) => {
  vi.mocked(api.get).mockImplementation(async ({ url, query }: any) => {
    if (url === '/api/upload/config/') {
      return { status: 200, content: {
        max_file_count: 20,
        anonymous,
        max_batch_size: anonymous ? 100 * 1024 ** 2 : null,
        max_file_size: 100 * 1024 * 1024,
        allowed_extensions: ['.pdf'],
        quota,
      } } as any
    }
    if (url === '/api/upload/request/') {
      return { status: 200, content: { upload_requests: history } } as any
    }
    if (url === '/api/upload/directories/') {
      const path = query.path as string
      return { status: 200, content: {
        path,
        updated_at: '2026-09-05T00:00:00Z',
        directories: path === '/' ? [{ name: '课程资料', path: '/课程资料', modified: null }] : [],
      } } as any
    }
    throw new Error(`Unexpected GET ${url}`)
  })
}

const mount = async () => {
  app = createApp(ResourceUpload)
  app.mount(container)
  await flush()
}

const buttonWithText = (label: string) => {
  const button = [...container.querySelectorAll<HTMLButtonElement>('button')]
    .find(item => item.textContent?.trim() === label)
  expect(button, `button with text ${label}`).toBeDefined()
  return button!
}

const confirmCourseDirectory = async () => {
  buttonWithText('课程资料').click()
  await flush()
  buttonWithText('确认目录').click()
  await flush()
}

const openEditor = async () => {
  buttonWithText('编辑投稿').click()
  await vi.dynamicImportSettled()
  await flush()
}

const selectCourseFile = async () => {
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!
  setInputFiles(input, [file()])
  await flush()
  await confirmCourseDirectory()
  return input
}

const submitAndReadKey = async () => {
  buttonWithText('提交审核').click()
  await flush()
  const form = vi.mocked(api.post).mock.lastCall![0].query as unknown as FormData
  const key = form.get('client_request_id')
  expect(key).toMatch(/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/)
  return key as string
}

const pendingResponse = () => {
  let resolve!: (value: any) => void
  const promise = new Promise<any>((resolvePromise) => { resolve = resolvePromise })
  return { promise, resolve }
}

const uploadBusy = {
  status: 429,
  errors: [{ field: 'files', err_code: 'throttled', err_msg: '当前上传繁忙，请稍后重试' }],
}

const prepareGuestRetry = async () => {
  mockApi([], undefined, true)
  vi.mocked(requestCaptchaProof).mockResolvedValueOnce('first').mockResolvedValueOnce('second')
  vi.mocked(api.post).mockResolvedValue(uploadBusy as any)
  await mount()
  return selectCourseFile()
}

beforeEach(() => {
  vi.clearAllMocks()
  container = document.createElement('div')
  document.body.append(container)
  Element.prototype.scrollIntoView = vi.fn()
})

afterEach(() => {
  app?.unmount()
  container.remove()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

const dropEntries = (...entries: unknown[]) => {
  const drop = new Event('drop', { bubbles: true, cancelable: true })
  const items = entries.map(entry => ({ kind: 'file', webkitGetAsEntry: () => entry }))
  Object.defineProperty(drop, 'dataTransfer', { value: { items, files: [] } })
  container.querySelector('[aria-label="选择要投稿的文件"]')!.dispatchEvent(drop)
}
const fileEntry = (name: string, read = (done: (item: File) => void) => done(file(name))) =>
  ({ isFile: true, isDirectory: false, name, file: read })
const directoryEntry = (name: string, readEntries: (...args: any[]) => void) =>
  ({ isFile: false, isDirectory: true, name, createReader: () => ({ readEntries }) })

describe('loading the upload editor on demand', () => {
  it('loads only after a click and lets a failed import be retried', async () => {
    const load = vi.fn(() => { throw new Error('chunk unavailable') })
    vi.doMock('./ResourceUploadEditDialog.vue', load)
    try {
      mockApi([makeRequest(1, 'pending', '/课程资料', '2026-09-05')])
      await mount()
      await vi.dynamicImportSettled()
      expect(load).not.toHaveBeenCalled()
      await openEditor()
      expect(load).toHaveBeenCalledOnce()
      expect(container.textContent).not.toContain('取消加载')
      expect(container.querySelector('#edit-upload-title')).toBeNull()
    } finally {
      vi.doUnmock('./ResourceUploadEditDialog.vue')
    }
    await openEditor()
    expect(container.querySelector('#edit-upload-title')).not.toBeNull()
  })

  it('unlocks the draft on timeout and ignores a late import before retrying', async () => {
    vi.useFakeTimers()
    mockApi([makeRequest(1, 'pending', '/课程资料', '2026-09-05')])
    await mount()
    await selectCourseFile()
    buttonWithText('编辑投稿').click()
    vi.advanceTimersByTime(15_000)
    await vi.dynamicImportSettled()
    await flush()
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    expect(buttonWithText('提交审核').disabled).toBe(false)
    await openEditor()
    expect(container.querySelector('#edit-upload-title')).not.toBeNull()
  })

  it('ignores a pending import when a second account has the same record id', async () => {
    setRequestIdentity(21)
    mockApi([makeRequest(1, 'pending', '/旧目录', '2026-09-05')])
    await mount()
    buttonWithText('编辑投稿').click()
    mockApi([makeRequest(1, 'pending', '/新目录', '2026-09-06')])
    setRequestIdentity(22)
    await vi.dynamicImportSettled()
    await flush()
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    expect(container.textContent).not.toContain('取消加载')
    await openEditor()
    expect(container.querySelector('#edit-upload-title')).not.toBeNull()
    setRequestIdentity(0)
    await flush()
  })
})

describe('upload file selection and scanning', () => {
  it('caps reads at four, preserves order and stops at the twentieth valid file without fetching another page', async () => {
    mockApi()
    await mount()
    let active = 0, peak = 0, reads = 0
    const entries = Array.from({ length: 1001 }, (_, i) => {
      const name = i === 0 ? '跳过.exe' : (i - 1) + '.pdf'
      return fileEntry(name, done => {
        reads++
        peak = Math.max(peak, ++active)
        queueMicrotask(() => { active--; done(file(name)) })
      })
    })
    const readEntries = vi.fn().mockImplementationOnce(done => done(entries))
      .mockImplementation(done => done([]))
    dropEntries(directoryEntry('试题', readEntries))
    await flush()
    await flush()
    expect(reads).toBe(21)
    expect(peak).toBe(4)
    expect(readEntries).toHaveBeenCalledTimes(1)
    const paths = [...container.querySelectorAll('[aria-label="已选择的文件"] p[title]')].map(item => item.getAttribute('title'))
    expect(paths).toEqual(Array.from({ length: 20 }, (_, i) => '试题/' + i + '.pdf'))
    const notice = container.querySelector('[role="dialog"] [role="alert"]')?.textContent
    expect(notice).toContain('跳过.exe')
    expect(notice).toContain('未继续扫描')
  })

  it('reads all batches and reports failed children without losing readable siblings', async () => {
    mockApi()
    await mount()
    const broken = { name: '损坏.pdf', isFile: true, file: (_done: unknown, fail: () => void) => fail() }
    const read = vi.fn().mockImplementationOnce(done => done([broken]))
      .mockImplementationOnce(done => done([directoryEntry('子目录', vi.fn().mockImplementationOnce(cb => cb([fileEntry('正常.pdf')])).mockImplementation(cb => cb([])))]))
      .mockImplementation((_done, fail) => fail())
    dropEntries(directoryEntry('试卷', read))
    await flush()
    expect(read).toHaveBeenCalledTimes(3)
    expect(container.querySelector('[aria-label="已选择的文件"]')?.textContent).toContain('试卷/子目录/正常.pdf')
    expect(container.textContent).toContain('读取失败：试卷/损坏.pdf 等 2 项')
    expect(container.textContent).not.toContain('未继续扫描')
  })

  it('blocks submission and competing selections while scanning and discards cancelled results', async () => {
    mockApi()
    await mount()
    const input = await selectCourseFile()
    const pending = pendingResponse()
    const late = vi.fn()
    dropEntries(fileEntry('慢.pdf', done => { void pending.promise.then(done) }),
      fileEntry('同批.pdf'), fileEntry('同批2.pdf'), fileEntry('同批3.pdf'), fileEntry('不再读取.pdf', late))
    await flush()
    expect(buttonWithText('提交审核').disabled).toBe(true)
    expect(buttonWithText('选择文件').disabled).toBe(true)
    expect(buttonWithText('清空全部').disabled).toBe(true)
    setInputFiles(input, [file('并行.pdf')])
    dropEntries(fileEntry('重复.pdf'))
    buttonWithText('取消扫描').click()
    await flush()
    expect(buttonWithText('提交审核').disabled).toBe(false)
    dropEntries(fileEntry('新文件.pdf'))
    await flush()
    pending.resolve(file('慢.pdf'))
    await flush()
    expect(late).not.toHaveBeenCalled()
    expect([...container.querySelectorAll('[aria-label="已选择的文件"] p[title]')].map(item => item.textContent))
      .toEqual(['资料.pdf', '新文件.pdf'])
    expect(api.post).not.toHaveBeenCalled()
  })

  it.each([
    { max_file_count: 1 }, { max_file_size: 4 }, { allowed_extensions: ['.txt'] },
  ])('abandons the staged batch only when refreshed file limits change (%j)', async change => {
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
    mockApi()
    await mount()
    const pending = pendingResponse()
    dropEntries(fileEntry('一.pdf'), fileEntry('二.pdf'), fileEntry('三.pdf'), fileEntry('四.pdf'),
      fileEntry('五.pdf', done => { void pending.promise.then(done) }))
    await flush()
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(buttonWithText('取消扫描')).toBeDefined()

    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: {
      anonymous: false, max_file_count: 20, max_file_size: 100 * 1024 ** 2, allowed_extensions: ['.pdf'],
      quota: { limit: 1024, used: 0, remaining: 1024 }, ...change,
    } } as never)
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(container.textContent).not.toContain('取消扫描')
    expect(container.textContent).toContain('请重新选择文件')
    pending.resolve(file('五.pdf'))
    await flush()
    expect(container.querySelector('[aria-label="已选择的文件"], [role="dialog"]')).toBeNull()
  })

  it.each(['account', 'unmount'])('abandons directory reads on %s changes', async change => {
    setRequestIdentity(11)
    mockApi()
    await mount()
    const pending = pendingResponse()
    const late = vi.fn()
    const read = vi.fn().mockImplementationOnce(done => { void pending.promise.then(done) }).mockImplementation(done => done([]))
    dropEntries(directoryEntry('旧目录', read))
    await flush()
    expect(buttonWithText('取消扫描')).toBeDefined()
    if (change === 'account') setRequestIdentity(12)
    else { app!.unmount(); app = undefined }
    pending.resolve([fileEntry('旧资料.pdf', late)])
    await flush()
    expect(read).toHaveBeenCalledTimes(1)
    expect(late).not.toHaveBeenCalled()
    expect(container.textContent).not.toContain('旧资料.pdf')
    expect(container.textContent).not.toContain('取消扫描')
    setRequestIdentity(0)
    await flush()
  })

  it('applies the configured size limit to both forms and counts retained files in edits', async () => {
    mockApi([makeRequest(4, 'pending', '/课程资料', '2026-09-05')])
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: {
      max_file_count: 2, max_file_size: 4, allowed_extensions: ['.pdf'], quota: { limit: 4096, used: 1024, remaining: 3072 },
    } } as never)
    await mount()
    setInputFiles(container.querySelector<HTMLInputElement>('input[type="file"]')!, [file('过大.pdf')])
    await flush()
    expect(container.textContent).toContain('过大.pdf 超过 4 B')
    await openEditor()
    const input = container.querySelector<HTMLInputElement>('#edit-upload-title')!.closest('[aria-busy]')!.querySelector<HTMLInputElement>('input[type="file"]')!
    setInputFiles(input, [file('编辑过大.pdf'), new File(['1'], '资料.PDF'), new File(['2'], '新.pdf'), new File(['3'], '多余.pdf')])
    await flush()
    expect(container.textContent).toContain('编辑过大.pdf 超过 4 B')
    expect(container.textContent).toContain('资料.PDF 已经在投稿中')
    expect(container.textContent).toContain('最多保留和上传 2 个文件')
    expect(container.querySelector('p[title="新.pdf"]')).not.toBeNull()
    expect(container.querySelector('p[title="多余.pdf"]')).toBeNull()
  })

  it('validates and submits the same trimmed folder name shown in the edit preview', async () => {
    mockApi([makeRequest(4, 'pending', '/课程资料', '2026-09-05')])
    await mount()
    await openEditor()
    container.querySelector<HTMLInputElement>('#edit-upload-title')!.closest('[aria-busy]')!.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click()
    await flush()
    const input = container.querySelector<HTMLInputElement>('#edit-new-folder-name')!
    for (const value of ['   ', '. ', '..  ', '新/资料']) {
      input.value = value
      input.dispatchEvent(new Event('input', { bubbles: true }))
      await flush()
      expect(buttonWithText('保存修改').disabled).toBe(true)
    }
    input.value = '  复习资料  '
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    expect(container.textContent).toContain('/课程资料/复习资料')
    vi.mocked(api.put).mockResolvedValueOnce({ status: 400 } as never)
    buttonWithText('保存修改').click()
    await flush()
    expect((vi.mocked(api.put).mock.lastCall![0].query as FormData).get('new_folder_name')).toBe('复习资料')
  })
})

describe('resource upload simplified flow', () => {
  it('retains selected files and the target while the visitor logs in from a full guest pool', async () => {
    mockApi([], { limit: 10, used: 8, remaining: 2 }, true)
    await mount()
    await selectCourseFile()
    expect(container.textContent).toContain('匿名投稿空间不足')
    expect(container.querySelector('a[href*="/login"]')?.getAttribute('target')).toBe('_blank')
    expect(buttonWithText('提交审核').disabled).toBe(true)
    mockApi()
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(container.textContent).not.toContain('匿名投稿空间不足')
    expect(buttonWithText('提交审核').disabled).toBe(false)
    vi.mocked(api.post).mockResolvedValue({ status: 403 } as any)
    await submitAndReadKey()
    expect(requestCaptchaProof).not.toHaveBeenCalled()
    expect((vi.mocked(api.post).mock.lastCall![0].query as unknown as FormData).get('target_path')).toBe('/课程资料')
  })

  it('verifies a guest before transfer and handles the last free space being taken', async () => {
    mockApi([], { limit: 10, used: 0, remaining: 10 }, true)
    vi.mocked(requestCaptchaProof).mockResolvedValueOnce(null).mockResolvedValueOnce('one-time')
    vi.mocked(api.post).mockResolvedValue({
      status: 413, errors: [{ field: 'quota', err_code: 'guest_upload_full' }],
    } as any)
    await mount()
    await selectCourseFile()
    buttonWithText('提交审核').click()
    await flush()
    expect(requestCaptchaProof).toHaveBeenCalledWith('guest_upload')
    expect(api.post).not.toHaveBeenCalled()
    await submitAndReadKey()
    expect(vi.mocked(api.post).mock.lastCall![0].options?.headers).toMatchObject({
      'X-Captcha-Proof': 'one-time', 'X-Upload-Bytes': '7',
    })
    expect(container.textContent).toContain('注册或登录')
    expect(container.textContent).toContain('资料.pdf')
  })

  it('reuses an unspent proof for only one manual retry of the same guest submission', async () => {
    await prepareGuestRetry()
    const key = await submitAndReadKey()
    expect(container.textContent).toContain('当前上传繁忙，请稍后重试')
    expect(api.post).toHaveBeenCalledTimes(1)
    expect(await submitAndReadKey()).toBe(key)
    expect(requestCaptchaProof).toHaveBeenCalledTimes(1)
    expect(vi.mocked(api.post).mock.lastCall![0].options?.headers).toMatchObject({
      'X-Captcha-Proof': 'first', 'X-Upload-Bytes': '7',
    })
    expect(await submitAndReadKey()).toBe(key)
    expect(requestCaptchaProof).toHaveBeenCalledTimes(2)
    expect(vi.mocked(api.post).mock.lastCall![0].options?.headers).toMatchObject({ 'X-Captcha-Proof': 'second' })
    expect(api.post).toHaveBeenCalledTimes(3)
  })

  it.each([
    { status: 429 },
    { status: 429, errors: [{ field: 'captcha', err_code: 'throttled' }] },
    { status: 429, errors: [{ field: 'files', err_code: 'other' }] },
    { status: 409, errors: uploadBusy.errors },
    { status: 502, errors: uploadBusy.errors },
  ])('requires a new guest proof after an ambiguous or unrelated error %j', async (response) => {
    await prepareGuestRetry()
    vi.mocked(api.post).mockResolvedValueOnce(response as any)
    const key = await submitAndReadKey()
    expect(await submitAndReadKey()).toBe(key)
    expect(requestCaptchaProof).toHaveBeenCalledTimes(2)
  })

  it('counts transfer time against the retry window and never sends a timed retry', async () => {
    vi.useFakeTimers()
    await prepareGuestRetry()
    const pending = pendingResponse()
    vi.mocked(api.post).mockReturnValueOnce(pending.promise)
    const key = await submitAndReadKey()
    vi.advanceTimersByTime(25_000)
    pending.resolve(uploadBusy)
    await flush()
    vi.advanceTimersByTime(6_000)
    expect(api.post).toHaveBeenCalledTimes(1)
    expect(await submitAndReadKey()).toBe(key)
    expect(requestCaptchaProof).toHaveBeenCalledTimes(2)
  })

  it('discards a retry proof when files change', async () => {
    const input = await prepareGuestRetry()
    const key = await submitAndReadKey()
    setInputFiles(input, [file('补充.pdf')])
    await flush()
    expect(await submitAndReadKey()).not.toBe(key)
    expect(requestCaptchaProof).toHaveBeenCalledTimes(2)
  })

  it('discards the proof on login and sends no guest headers as a member', async () => {
    await prepareGuestRetry()
    const key = await submitAndReadKey()
    mockApi()
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(await submitAndReadKey()).not.toBe(key)
    expect(vi.mocked(api.post).mock.lastCall![0].options?.headers).toEqual({})
    mockApi([], undefined, true)
    window.dispatchEvent(new Event('focus'))
    await flush()
    await submitAndReadKey()
    expect(requestCaptchaProof).toHaveBeenCalledTimes(2)
  })

  it('shows guest history without promising mail delivery or editing', async () => {
    mockApi([], { limit: 10, used: 0, remaining: 10 }, true)
    vi.mocked(requestCaptchaProof).mockResolvedValueOnce('one-time')
    const guest = { ...makeRequest(8, 'pending', '/课程资料', '2026-09-05'), uploaded_by: null, can_edit: false }
    vi.mocked(api.post).mockResolvedValue({ status: 201, content: { upload_request: guest } } as any)
    await mount()
    await selectCourseFile()
    await submitAndReadKey()
    expect(container.textContent).toContain('投稿 #8 已提交')
    expect(container.textContent).not.toContain('站内信和邮件')
    expect(container.textContent).not.toContain('编辑投稿')
  })

  it.each([
    ['file picker', (root: HTMLElement) => setInputFiles(root.querySelectorAll<HTMLInputElement>('input[type="file"]')[0]!, [file()])],
    ['folder picker', (root: HTMLElement) => {
      const folderFile = file()
      Object.defineProperty(folderFile, 'webkitRelativePath', { configurable: true, value: '课程/资料.pdf' })
      setInputFiles(root.querySelectorAll<HTMLInputElement>('input[type="file"]')[1]!, [folderFile])
    }],
    ['drop', (root: HTMLElement) => {
      const drop = new Event('drop', { bubbles: true, cancelable: true })
      Object.defineProperty(drop, 'dataTransfer', { value: { items: [], files: [file()] } })
      root.querySelector<HTMLElement>('[aria-label="选择要投稿的文件"]')!.dispatchEvent(drop)
    }],
  ])('opens the directory modal after valid files arrive through the %s', async (_name, addFiles) => {
    mockApi()
    await mount()
    addFiles(container)
    await flush()
    expect(container.querySelector('[role="dialog"]')).not.toBeNull()
    expect(container.textContent).toContain('选择目标目录')
  })

  it('does not open the directory modal when every selected file is rejected', async () => {
    mockApi()
    await mount()
    setInputFiles(container.querySelector<HTMLInputElement>('input[type="file"]')!, [file('程序.exe')])
    await flush()
    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(container.textContent).toContain('格式暂不支持')
  })

  it('confirms a directory before submit and keeps it when more files are added', async () => {
    mockApi()
    const submitted = makeRequest(9, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    vi.mocked(api.post).mockResolvedValue({ status: 201, content: { upload_request: submitted } } as any)
    await mount()

    const inputs = container.querySelectorAll<HTMLInputElement>('input[type="file"]')
    setInputFiles(inputs[0]!, [file()])
    await flush()
    const folderButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '课程资料')!
    folderButton.click()
    await flush()
    const confirmButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '确认目录')!
    expect(confirmButton.disabled).toBe(false)
    confirmButton.click()
    await flush()
    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(container.textContent).toContain('/课程资料')

    setInputFiles(inputs[0]!, [file('补充.pdf')])
    await flush()
    expect(container.querySelector('[role="dialog"]')).toBeNull()

    const submitButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '提交审核')!
    expect(submitButton.disabled).toBe(false)
    submitButton.click()
    await flush()
    expect(api.post).toHaveBeenCalledTimes(1)
    const formData = vi.mocked(api.post).mock.calls[0]![0].query as unknown as FormData
    expect(formData.get('target_path')).toBe('/课程资料')
    expect(formData.getAll('relative_paths')).toEqual(['资料.pdf', '补充.pdf'])
    expect(container.textContent).toContain('尚未选择目录')
  })

  it('keeps files when directory selection is cancelled and validates root folder creation', async () => {
    mockApi()
    await mount()
    setInputFiles(container.querySelector<HTMLInputElement>('input[type="file"]')!, [file()])
    await flush()

    const confirmButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '确认目录')!
    expect(confirmButton.disabled).toBe(true)
    const checkbox = container.querySelector<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')!
    checkbox.click()
    await flush()
    const folderName = container.querySelector<HTMLInputElement>('#submission-new-folder-name')!
    folderName.value = '新资料'
    folderName.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    expect(confirmButton.disabled).toBe(false)

    const cancelButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '取消')!
    cancelButton.click()
    await flush()
    expect(container.textContent).toContain('已选择的文件')
    expect(container.textContent).toContain('尚未选择目录')
    const submitButton = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '提交审核')!
    expect(submitButton.disabled).toBe(true)
  })

  it('shows neutral grouped filters and orders each result by newest first', async () => {
    mockApi([
      makeRequest(1, 'approved', '/已通过-旧', '2026-09-01T00:00:00Z'),
      makeRequest(2, 'rejected', '/已退回', '2026-09-04T00:00:00Z'),
      makeRequest(3, 'pending', '/待审核', '2026-09-03T00:00:00Z'),
      makeRequest(4, 'publish_failed', '/发布异常', '2026-09-05T00:00:00Z'),
      makeRequest(5, 'approved', '/已通过-新', '2026-09-02T00:00:00Z'),
    ])
    await mount()

    expect([...container.querySelectorAll<HTMLElement>('article[id^="upload-record-"]')].map(item => item.id))
      .toEqual(['upload-record-4', 'upload-record-2', 'upload-record-3', 'upload-record-5', 'upload-record-1'])
    const issuesFilter = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim().startsWith('异常'))!
    issuesFilter.click()
    await flush()
    expect([...container.querySelectorAll<HTMLElement>('article[id^="upload-record-"]')].map(item => item.id))
      .toEqual(['upload-record-4', 'upload-record-2'])
    expect(container.textContent).toContain('发布异常：同步失败')
    expect(container.textContent).toContain('退回原因：目录不合适')
  })

  it('keeps submitted files fixed while uploading and clears them after success', async () => {
    mockApi()
    const response = pendingResponse()
    vi.mocked(api.post).mockReturnValue(response.promise)
    await mount()
    const fileInput = container.querySelector<HTMLInputElement>('input[type="file"]')!
    setInputFiles(fileInput, [file()])
    await flush()
    await confirmCourseDirectory()

    buttonWithText('提交审核').click()
    await flush()
    const removeButton = container.querySelector<HTMLButtonElement>('[aria-label="移除 资料.pdf"]')!
    expect(fileInput.disabled).toBe(true)
    expect(buttonWithText('选择文件').disabled).toBe(true)
    expect(buttonWithText('清空全部').disabled).toBe(true)
    expect(removeButton.disabled).toBe(true)

    // A picker or drag operation started before upload can still deliver its event.
    setInputFiles(fileInput, [file('上传中追加.pdf')])
    const drop = new Event('drop', { bubbles: true, cancelable: true })
    Object.defineProperty(drop, 'dataTransfer', { value: { items: [], files: [file('拖放追加.pdf')] } })
    container.querySelector<HTMLElement>('[aria-label="选择要投稿的文件"]')!.dispatchEvent(drop)
    buttonWithText('清空全部').dispatchEvent(new MouseEvent('click', { bubbles: true }))
    removeButton.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await flush()
    const selectedList = container.querySelector('[aria-label="已选择的文件"]')!
    expect(selectedList.querySelectorAll('li')).toHaveLength(1)
    expect(selectedList.textContent).toContain('资料.pdf')
    expect(selectedList.textContent).not.toContain('追加.pdf')
    const formData = vi.mocked(api.post).mock.calls[0]![0].query as unknown as FormData
    expect(formData.getAll('relative_paths')).toEqual(['资料.pdf'])

    response.resolve({ status: 201, content: {
      upload_request: makeRequest(9, 'pending', '/课程资料', '2026-09-05T08:00:00Z'),
    } })
    await flush()
    expect(container.querySelector('[aria-label="已选择的文件"]')).toBeNull()
    expect(container.textContent).toContain('尚未选择目录')
    expect(buttonWithText('提交审核').disabled).toBe(true)
    expect(container.querySelector('#upload-record-9')).not.toBeNull()
  })

  it('finishes progress immediately and lets the next files be prepared while quota is refreshed', async () => {
    mockApi()
    await mount()
    await selectCourseFile()
    const submitted = makeRequest(9, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    vi.mocked(api.post).mockImplementationOnce(async ({ onUploadProgress }) => {
      onUploadProgress?.({ loaded: 7, total: 7 })
      return { status: 201, content: { upload_request: submitted } } as never
    })
    const config = pendingResponse()
    vi.mocked(api.get).mockReturnValueOnce(config.promise)
    buttonWithText('提交审核').click()
    await flush()
    expect(vi.mocked(api.get).mock.lastCall![0].url).toBe('/api/upload/config/')
    expect(container.querySelector('#upload-record-9')).not.toBeNull()
    expect(container.querySelector('[role="progressbar"]')).toBeNull()
    expect(container.textContent).not.toContain('正在创建投稿记录')
    expect(container.textContent).toContain('正在刷新上传额度')
    expect(buttonWithText('选择文件').disabled).toBe(false)
    await selectCourseFile()
    expect(buttonWithText('提交审核').disabled).toBe(true)
    buttonWithText('提交审核').click()
    config.resolve({ status: 503 })
    await flush()
    expect(container.textContent).toContain('暂时无法获取上传额度')
    expect(buttonWithText('提交审核').disabled).toBe(true)
    expect(api.post).toHaveBeenCalledTimes(1)
    buttonWithText('重试').click()
    await flush()
    expect(buttonWithText('提交审核').disabled).toBe(false)
    expect(container.textContent).not.toContain('暂时无法获取上传额度')
  })

  it('ignores a stale quota refresh and prevents editing against unconfirmed quota', async () => {
    const record = makeRequest(1, 'rejected', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record])
    await mount()
    await openEditor()
    expect(buttonWithText('保存修改').disabled).toBe(false)
    const stale = pendingResponse()
    vi.mocked(api.get).mockReturnValueOnce(stale.promise)
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(true)
    window.dispatchEvent(new Event('focus'))
    await flush()
    stale.resolve({ status: 503 })
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(false)
    expect(container.textContent).not.toContain('暂时无法获取上传额度')
  })

  it('does not claim another upload in the same directory and reuses the key when retrying', async () => {
    const history: ResourceUploadRequest[] = []
    mockApi(history)
    vi.mocked(api.post).mockRejectedValueOnce(new Error('网络连接中断'))
      .mockRejectedValueOnce(new Error('响应丢失'))
    await mount()
    await selectCourseFile()
    history.push(
      makeRequest(1, 'approved', '/课程资料', '2026-09-04T08:00:00Z'),
      { ...makeRequest(2, 'pending', '/课程资料', '2026-09-06T08:00:00Z'), client_request_id: crypto.randomUUID() },
    )
    const key = await submitAndReadKey()
    expect(container.textContent).toContain('已保留所选文件')
    expect(container.textContent).not.toContain('投稿 #1 已提交')
    expect(container.textContent).not.toContain('投稿 #2 已提交')
    expect(container.querySelector('[aria-label="已选择的文件"]')?.textContent).toContain('资料.pdf')
    expect(buttonWithText('提交审核').disabled).toBe(false)

    history.push({ ...makeRequest(3, 'pending', '/课程资料', '2026-09-05T08:00:00Z'), client_request_id: key })
    expect(await submitAndReadKey()).toBe(key)
    expect(container.querySelector('[aria-label="已选择的文件"]')).toBeNull()
    expect(container.textContent).toContain('投稿 #3 已提交')
    expect(container.textContent).not.toContain('已保留所选文件')
  })

  it('does not recover a rejected submission even if its key is already in the history', async () => {
    const history: ResourceUploadRequest[] = []
    mockApi(history)
    vi.mocked(api.post).mockImplementationOnce(async ({ query }) => {
      const key = (query as unknown as FormData).get('client_request_id') as string
      history.push({ ...makeRequest(4, 'pending', '/课程资料', '2026-09-05T08:00:00Z'), client_request_id: key })
      return { status: 409, errors: [{ err_msg: '此提交编号已用于其他投稿' }] } as any
    })
    await mount()
    await selectCourseFile()
    await submitAndReadKey()
    expect(container.textContent).toContain('此提交编号已用于其他投稿')
    expect(container.textContent).not.toContain('投稿 #4 已提交')
    expect(container.querySelector('[aria-label="已选择的文件"]')).not.toBeNull()
  })

  it('retains the selection and key when both creation and the recovery lookup fail', async () => {
    mockApi()
    vi.mocked(api.post).mockRejectedValueOnce(new Error('网络中断'))
      .mockRejectedValueOnce(new Error('网络中断'))
    await mount()
    await selectCourseFile()
    vi.mocked(api.get).mockRejectedValueOnce(new Error('历史加载失败'))
    const key = await submitAndReadKey()
    expect(container.textContent).toContain('已保留所选文件')
    expect(await submitAndReadKey()).toBe(key)
  })

  it('recovers a committed submission after a gateway error using the echoed key', async () => {
    const history: ResourceUploadRequest[] = []
    mockApi(history)
    vi.mocked(api.post).mockImplementationOnce(async ({ query }) => {
      const key = (query as unknown as FormData).get('client_request_id') as string
      history.push({ ...makeRequest(4, 'pending', '/课程资料', '2026-09-05T08:00:00Z'), client_request_id: key })
      return { status: 502, content: {} } as any
    })
    await mount()
    await selectCourseFile()
    await submitAndReadKey()
    expect(container.textContent).toContain('投稿 #4 已提交')
    expect(container.querySelector('[aria-label="已选择的文件"]')).toBeNull()
  })

  it('reuses the original directory key after discarding a folder name or switching back', async () => {
    mockApi()
    vi.mocked(api.post).mockRejectedValue(new Error('响应丢失'))
    await mount()
    await selectCourseFile()
    const first = await submitAndReadKey()
    const toggleNewFolder = async () => {
      container.querySelector<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')!.click()
      await flush()
    }
    const draftFolder = async () => {
      buttonWithText('更改目录').click()
      await flush()
      await toggleNewFolder()
      const folder = container.querySelector<HTMLInputElement>('#submission-new-folder-name')!
      folder.value = '新资料'
      folder.dispatchEvent(new Event('input', { bubbles: true }))
      await flush()
    }
    const confirmAndRetry = async () => {
      buttonWithText('确认目录').click()
      await flush()
      return submitAndReadKey()
    }

    await draftFolder()
    await toggleNewFolder()
    expect(await confirmAndRetry()).toBe(first)
    await draftFolder()
    expect(await confirmAndRetry()).not.toBe(first)
    buttonWithText('更改目录').click()
    await flush()
    await toggleNewFolder()
    expect(await confirmAndRetry()).toBe(first)
    expect(api.post).toHaveBeenCalledTimes(4)
  })

  it('generates a UUIDv4 with getRandomValues once and reuses it when randomUUID is unavailable', async () => {
    mockApi()
    vi.mocked(api.post).mockRejectedValue(new Error('响应丢失'))
    await mount()
    await selectCourseFile()
    const getRandomValues = vi.fn((bytes: Uint8Array) => bytes.fill(0xff))
    vi.stubGlobal('crypto', { getRandomValues })
    const first = await submitAndReadKey()
    expect(first).toBe('ffffffff-ffff-4fff-bfff-ffffffffffff')
    expect(await submitAndReadKey()).toBe(first)
    expect(api.post).toHaveBeenCalledTimes(2)
    expect(getRandomValues).toHaveBeenCalledTimes(1)
  })

  it('keeps the selection without posting when no request ID can be generated', async () => {
    mockApi()
    await mount()
    await selectCourseFile()
    vi.stubGlobal('crypto', undefined)
    buttonWithText('提交审核').click()
    await flush()
    expect(api.post).not.toHaveBeenCalled()
    expect(container.textContent).toContain('请升级或更换浏览器后重试')
    expect(container.querySelector('[aria-label="已选择的文件"]')?.textContent).toContain('资料.pdf')
  })

  it('rotates the key only when the submitted files or target change', async () => {
    mockApi()
    vi.mocked(api.post).mockRejectedValue(new Error('网络连接中断'))
    await mount()
    const input = await selectCourseFile()
    const first = await submitAndReadKey()
    setInputFiles(input, [file('不支持.exe')])
    await flush()
    expect(await submitAndReadKey()).toBe(first)
    setInputFiles(input, [file('补充.pdf')])
    await flush()
    const added = await submitAndReadKey()
    expect(added).not.toBe(first)
    container.querySelector<HTMLButtonElement>('[aria-label="移除 补充.pdf"]')!.click()
    await flush()
    const removed = await submitAndReadKey()
    expect(removed).not.toBe(added)
    buttonWithText('更改目录').click()
    await flush()
    container.querySelector<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')!.click()
    await flush()
    const folder = container.querySelector<HTMLInputElement>('#submission-new-folder-name')!
    folder.value = '新资料'
    folder.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    buttonWithText('确认目录').click()
    await flush()
    expect(await submitAndReadKey()).not.toBe(removed)
  })

  it.each(['rejected', 'revised'])('keeps the proposed replacement while reconciling a %s edit', async (kind) => {
    const request = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([request])
    await mount()
    await openEditor()
    container.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!.click()
    await flush()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!, [file('修订.pdf')])
    await flush()
    mockApi([kind === 'rejected'
      ? makeRequest(1, 'rejected', request.target_path, request.created_at)
      : { ...request, revision: 2 }])
    vi.mocked(api.put).mockResolvedValueOnce({ status: 409, errors: [] } as never)
    buttonWithText('保存修改').click()
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(true)
    expect(container.querySelector('p[title="修订.pdf"]')).not.toBeNull()
    expect(container.querySelector('[aria-label="撤销删除 资料.pdf"]')).not.toBeNull()
    expect(api.put).toHaveBeenCalledTimes(1)
    if (kind === 'revised') {
      buttonWithText('放弃本地修改并载入新版').click()
      await flush()
      expect(container.querySelector('p[title="修订.pdf"]')).toBeNull()
      expect(buttonWithText('保存修改').disabled).toBe(true)
      return
    }
    expect(container.textContent).toContain('管理员已退回投稿。退回原因：目录不合适')
    buttonWithText('已阅读退回原因，保留修改继续编辑').click()
    await flush()
    vi.mocked(api.put).mockResolvedValueOnce({ status: 200, content: { upload_request: { ...request, revision: 2 } } } as never)
    buttonWithText('保存修改').click()
    await flush()
    const data = vi.mocked(api.put).mock.calls[1]![0].query as unknown as FormData
    expect(data.get('expected_status')).toBe('rejected')
    expect(data.getAll('remove_file_ids')).toEqual(['10'])
    expect((data.get('files') as File).name).toBe('修订.pdf')
    expect(data.getAll('relative_paths')).toEqual(['修订.pdf'])
  })

  it('counts only added file size against the remaining quota when editing', async () => {
    const request = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([request], { limit: 2048, used: 2044, remaining: 4 })
    await mount()
    await openEditor()
    const editFileInput = container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!
    expect(buttonWithText('保存修改').disabled).toBe(true)

    setInputFiles(editFileInput, [new File(['12345'], '超额.pdf', { type: 'application/pdf' })])
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(true)
    container.querySelector('p[title="超额.pdf"]')!.closest('li')!.querySelector('button')!.click()
    await flush()

    setInputFiles(editFileInput, [new File(['1234'], '额度内.pdf', { type: 'application/pdf' })])
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(false)
    expect(api.put).not.toHaveBeenCalled()
  })

  it('prevents restoring an old file over a case-equivalent replacement', async () => {
    mockApi([makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')])
    await mount()
    await openEditor()
    container.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!.click()
    await flush()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!, [file('资料.PDF')])
    await flush()
    container.querySelector<HTMLButtonElement>('[aria-label="撤销删除 资料.pdf"]')!.click()
    await flush()
    expect(container.textContent).toContain('请先移除与原文件路径冲突的新增文件')
    expect(container.querySelector('[aria-label="撤销删除 资料.pdf"]')).not.toBeNull()
    expect(api.put).not.toHaveBeenCalled()
  })

  it.each(['poll', 'manual'])('refreshes the quota after approval on %s refresh', async mode => {
    vi.useFakeTimers()
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record], { limit: 1024, used: 1024, remaining: 0 })
    await mount()
    await selectCourseFile()
    expect(buttonWithText('提交审核').disabled).toBe(true)
    mockApi([{ ...record, status: 'approved', can_edit: false }], { limit: 1024, used: 0, remaining: 1024 })
    if (mode === 'poll') await vi.advanceTimersByTimeAsync(60_000)
    else buttonWithText('刷新').click()
    await flush()
    expect(buttonWithText('提交审核').disabled).toBe(false)
    expect(container.querySelector('[role="meter"]')?.getAttribute('aria-valuenow')).toBe('0')
  })

  it('refreshes the quota when an edit conflict reveals approval of the last pending upload', async () => {
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record], { limit: 1024, used: 1024, remaining: 0 })
    await mount()
    await openEditor()
    container.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!.click()
    await flush()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!, [file('替换.pdf')])
    await flush()
    mockApi([{ ...record, status: 'approved', can_edit: false }], { limit: 1024, used: 0, remaining: 1024 })
    vi.mocked(api.put).mockResolvedValueOnce({ status: 409 } as never)
    buttonWithText('保存修改').click()
    await flush()
    expect(container.textContent).toContain('这份投稿已无法编辑')
    expect(container.querySelector('[role="meter"]')?.getAttribute('aria-valuenow')).toBe('0')
    expect(container.querySelector('p[title="替换.pdf"]')).not.toBeNull()
  })

  it('rechecks a rejected upload once it expires, then stops polling after cleanup', async () => {
    vi.useFakeTimers()
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
    const record = makeRequest(1, 'rejected', '/课程资料', '2026-09-05T08:00:00Z')
    record.files_expires_at = new Date(Date.now() + 90_000).toISOString()
    mockApi([record], { limit: 1024, used: 1024, remaining: 0 })
    await mount()
    vi.mocked(api.get).mockClear()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(api.get).not.toHaveBeenCalled()
    mockApi([{ ...record, can_edit: false, files_deleted_at: record.files_expires_at }], { limit: 1024, used: 0, remaining: 1024 })
    await vi.advanceTimersByTimeAsync(60_000)
    await flush()
    expect(container.querySelector('[role="meter"]')?.getAttribute('aria-valuenow')).toBe('0')
    vi.mocked(api.get).mockClear()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(api.get).not.toHaveBeenCalled()
  })

  it.each(['disconnect', 'proxy'])('confirms the exact committed edit after a %s failure', async failure => {
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record])
    await mount()
    await openEditor()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!, [file('修订.pdf')])
    await flush()
    if (failure === 'disconnect') vi.mocked(api.put).mockRejectedValueOnce(new Error('断线'))
    else vi.mocked(api.put).mockResolvedValueOnce({ status: 502 } as never)
    vi.mocked(api.get).mockImplementationOnce(async ({ query }: any) => ({
      status: 200,
      content: {
        confirmed_edit: { edit_request_id: query.edit_request_id, upload_request_id: record.id, revision: 2 },
        upload_requests: [{ ...record, revision: 3 }],
      },
    } as never))
    buttonWithText('保存修改').click()
    await flush()
    const token = (vi.mocked(api.put).mock.calls[0]![0].query as FormData).get('edit_request_id')
    expect(token).toMatch(/^[0-9a-f-]{36}$/)
    expect(api.get).toHaveBeenCalledWith({ url: '/api/upload/request/', query: { edit_request_id: token } })
    expect(api.put).toHaveBeenCalledTimes(1)
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    expect(container.textContent).not.toContain('其他窗口已提交新版')
  })

  it('can check an edit without resending files after its commit uses the last free bytes', async () => {
    vi.useFakeTimers()
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record], { limit: 1031, used: 1024, remaining: 7 })
    await mount()
    await openEditor()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!, [file('修订.pdf')])
    await flush()
    vi.mocked(api.put).mockRejectedValueOnce(new Error('断线'))
    buttonWithText('保存修改').click()
    await flush()
    const token = (vi.mocked(api.put).mock.lastCall![0].query as FormData).get('edit_request_id')
    expect(container.textContent).toContain('暂时无法确认是否保存成功')
    const latest = { ...record, revision: 2, total_size: 1031 }
    mockApi([latest], { limit: 1031, used: 1031, remaining: 0 })
    await vi.advanceTimersByTimeAsync(60_000)
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(true)
    expect(container.textContent).not.toContain('请减少文件后重试')
    const receipt = (id: FormDataEntryValue | null) => ({
      status: 200,
      content: {
        confirmed_edit: { edit_request_id: id, upload_request_id: record.id, revision: 2 },
        upload_requests: [latest],
      },
    } as never)
    vi.mocked(api.get).mockResolvedValueOnce(receipt('another-window'))
    buttonWithText('核对保存结果').click()
    await flush()
    expect(container.querySelector('p[title="修订.pdf"]')).not.toBeNull()
    vi.mocked(api.get).mockResolvedValueOnce(receipt(token))
    buttonWithText('核对保存结果').click()
    await flush()
    expect(api.get).toHaveBeenCalledWith({ url: '/api/upload/request/', query: { edit_request_id: token } })
    expect(api.put).toHaveBeenCalledTimes(1)
    expect(container.querySelector('#edit-upload-title')).toBeNull()
  })

  it('serializes receipt checks with retries and invalidates a receipt when the draft changes', async () => {
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record])
    await mount()
    await openEditor()
    const input = container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!
    setInputFiles(input, [file('修订.pdf')])
    await flush()
    vi.mocked(api.put).mockRejectedValueOnce(new Error('断线'))
    buttonWithText('保存修改').click()
    await flush()
    const check = pendingResponse()
    vi.mocked(api.get).mockClear().mockReturnValueOnce(check.promise)
    const recheck = buttonWithText('核对保存结果')
    recheck.click()
    recheck.click()
    buttonWithText('保存修改').click()
    await flush()
    expect(api.get).toHaveBeenCalledTimes(1)
    expect(api.put).toHaveBeenCalledTimes(1)
    expect(input.matches(':disabled')).toBe(true)
    check.resolve({ status: 503 })
    await flush()
    expect(buttonWithText('保存修改').disabled).toBe(false)
    // A duplicate filename does not change the draft.
    setInputFiles(input, [file('修订.pdf')])
    await flush()
    expect(buttonWithText('核对保存结果').disabled).toBe(false)
    setInputFiles(input, [file('另一个.pdf')])
    await flush()
    expect(container.textContent).not.toContain('核对保存结果')
  })

  it('retains an unconfirmed edit and only reuses its token for the same payload', async () => {
    const record = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([record])
    await mount()
    await openEditor()
    const input = container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!
    setInputFiles(input, [file('修订.pdf')])
    await flush()
    mockApi([{ ...record, revision: 2 }])
    const attempt = async () => {
      vi.mocked(api.put).mockRejectedValueOnce(new Error('断线'))
      buttonWithText('保存修改').click()
      await flush()
      expect(container.textContent).toContain('暂时无法确认是否保存成功')
      expect(container.querySelector('p[title="修订.pdf"]')).not.toBeNull()
      return (vi.mocked(api.put).mock.lastCall![0].query as FormData).get('edit_request_id')
    }
    const token = await attempt()
    expect(await attempt()).toBe(token)
    setInputFiles(input, [file('增加.pdf')])
    await flush()
    expect(await attempt()).not.toBe(token)
  })

  it('keeps an unsent new submission and its retry key isolated from the editor and its upload progress', async () => {
    const record = makeRequest(1, 'pending', '/课程资料/重点', '2026-09-05')
    record.creates_new_folder = true
    mockApi([record])
    vi.mocked(api.post).mockResolvedValue(uploadBusy as never)
    const response = pendingResponse()
    vi.mocked(api.put).mockReturnValueOnce(response.promise)
    await mount()
    const createInput = await selectCourseFile()
    const key = await submitAndReadKey()
    await openEditor()
    const inputs = container.querySelectorAll<HTMLInputElement>('input[type="file"]')
    const openCreate = vi.spyOn(createInput, 'click')
    const openEdit = vi.spyOn(inputs[3], 'click')
    buttonWithText('添加文件夹').click()
    expect(openEdit).toHaveBeenCalledOnce()
    expect(openCreate).not.toHaveBeenCalled()
    const extra = file('补充.pdf')
    Object.defineProperty(extra, 'webkitRelativePath', { value: '期末/补充.pdf' })
    setInputFiles(inputs[3], [extra])
    await flush()
    expect(container.querySelector('[aria-label="待追加的文件"]')?.textContent).toContain('期末/补充.pdf')
    buttonWithText('保存修改').click()
    await flush()
    const { query, onUploadProgress } = vi.mocked(api.put).mock.lastCall![0]
    const form = query as FormData
    expect(form.get('target_path')).toBe('/课程资料')
    expect(form.get('new_folder_name')).toBe('重点')
    expect(form.getAll('relative_paths')).toEqual(['期末/补充.pdf'])
    expect(form.has('client_request_id')).toBe(false)
    onUploadProgress?.({ loaded: 3, total: 6 })
    await flush()
    expect(container.textContent).toContain('正在上传 50%')
    expect(container.querySelector('[role="progressbar"]')).toBeNull()
    onUploadProgress?.({ loaded: 6, total: 6 })
    await flush()
    expect(container.textContent).toContain('正在保存修改')
    response.resolve({ status: 200, content: { upload_request: { ...record, revision: 2 } } })
    await flush()
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    expect(await submitAndReadKey()).toBe(key)
    const draft = vi.mocked(api.post).mock.lastCall![0].query as unknown as FormData
    expect(draft.getAll('relative_paths')).toEqual(['资料.pdf'])
    expect(draft.has('edit_request_id')).toBe(false)
    expect(draft.has('new_folder_name')).toBe(false)
  })

  it('ignores an old edit completion after another account opens its own editor', async () => {
    setRequestIdentity(31)
    const old = makeRequest(1, 'pending', '/旧目录', '2026-09-05')
    const next = makeRequest(2, 'pending', '/新目录', '2026-09-06')
    mockApi([old])
    const response = pendingResponse()
    vi.mocked(api.put).mockReturnValueOnce(response.promise)
    await mount()
    await openEditor()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2], [file('旧文件.pdf')])
    await flush()
    buttonWithText('保存修改').click()
    await flush()
    expect(api.put).toHaveBeenCalledOnce()
    mockApi([next])
    setRequestIdentity(32)
    await flush()
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    await openEditor()
    setInputFiles(container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2], [file('新文件.pdf')])
    await flush()
    response.resolve({ status: 200, content: { upload_request: { ...old, revision: 2 } } })
    await flush()
    expect(container.querySelector('#upload-record-1')).toBeNull()
    expect(container.querySelector('#upload-record-2')).not.toBeNull()
    expect(container.querySelector('[aria-label="待追加的文件"]')?.textContent).toContain('新文件.pdf')
    expect(buttonWithText('保存修改').disabled).toBe(false)
    setRequestIdentity(0)
    await flush()
  })

  it('keeps edit files fixed while saving and closes the edit dialog after success', async () => {
    const request = makeRequest(1, 'pending', '/课程资料', '2026-09-05T08:00:00Z')
    mockApi([request])
    const response = pendingResponse()
    vi.mocked(api.put).mockReturnValue(response.promise)
    await mount()
    await openEditor()
    const editFileInput = container.querySelectorAll<HTMLInputElement>('input[type="file"]')[2]!
    setInputFiles(editFileInput, [file('补充.pdf')])
    await flush()
    buttonWithText('保存修改').click()
    await flush()

    const existingRemove = container.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!
    const addedRemove = container.querySelector('p[title="补充.pdf"]')!
      .closest('li')!.querySelector<HTMLButtonElement>('button')!
    expect(editFileInput.matches(':disabled')).toBe(true)
    expect(buttonWithText('添加文件').matches(':disabled')).toBe(true)
    expect(buttonWithText('添加文件夹').matches(':disabled')).toBe(true)
    expect(existingRemove.matches(':disabled')).toBe(true)
    expect(addedRemove.matches(':disabled')).toBe(true)
    setInputFiles(editFileInput, [file('保存中追加.pdf')])
    existingRemove.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    addedRemove.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await flush()
    expect(container.querySelector('p[title="补充.pdf"]')).not.toBeNull()
    expect(container.querySelector('p[title="保存中追加.pdf"]')).toBeNull()
    expect(container.querySelector('[aria-label="撤销删除 资料.pdf"]')).toBeNull()
    const formData = vi.mocked(api.put).mock.calls[0]![0].query as unknown as FormData
    expect(formData.get('expected_revision')).toBe('1')
    expect(formData.get('expected_status')).toBe('pending')
    expect(formData.getAll('relative_paths')).toEqual(['补充.pdf'])
    expect(formData.getAll('remove_file_ids')).toEqual([])

    response.resolve({ status: 200, content: {
      upload_request: { ...request, revision: 2, updated_at: '2026-09-05T09:00:00Z' },
    } })
    await flush()
    expect(container.querySelector('#edit-upload-title')).toBeNull()
    expect(container.querySelector('#upload-record-1')).not.toBeNull()
  })
})
