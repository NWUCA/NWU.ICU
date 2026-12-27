<template>
  <main class="min-h-screen bg-zinc-50 px-4 py-8 text-zinc-950 sm:px-6 sm:py-10">
    <div class="mx-auto max-w-6xl">
      <LoadingSkeleton v-if="loading && !session" label="正在验证管理权限" :rows="4" />
      <LoadError v-else-if="sessionError" :message="sessionError" :busy="loading" @retry="loadSession" />

      <div v-else-if="notFound" class="py-24 text-center">
        <p class="text-7xl font-semibold text-zinc-300">404</p>
        <h1 class="mt-4 text-lg font-semibold text-zinc-950">页面不存在</h1>
        <a href="/" class="btn-secondary mt-6">返回主页</a>
      </div>

      <section v-else-if="session && !session.passkey_enrolled" class="surface-card mx-auto max-w-lg p-6">
        <div class="mb-5 flex h-10 w-10 items-center justify-center rounded-lg border border-zinc-200 bg-zinc-50"><KeyRound class="h-5 w-5 text-zinc-700" aria-hidden="true" /></div>
        <p class="text-xs font-medium text-zinc-500">首次绑定</p>
        <h1 class="mt-2 text-2xl font-semibold">绑定管理员 Passkey</h1>
        <p class="mt-3 text-sm leading-6 text-zinc-600">
          请先通过 SSH 执行 <code class="break-all rounded bg-zinc-100 px-1 py-0.5 text-xs">/nwuicu passkey enroll &lt;username&gt;</code>，再输入五分钟内有效的一次性许可码。
        </p>
        <label for="manage-passkey-device" class="mt-6 block text-sm font-medium text-zinc-700">设备名称</label>
        <input id="manage-passkey-device" v-model.trim="deviceName" maxlength="100" autocomplete="off" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" placeholder="例如：Windows Hello" />
        <label for="manage-enrollment-code" class="mt-4 block text-sm font-medium text-zinc-700">一次性许可码</label>
        <input id="manage-enrollment-code" v-model.trim="enrollmentCode" maxlength="128" autocomplete="one-time-code" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 font-mono shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" />
        <button :disabled="passkeyBusy || !deviceName || !enrollmentCode" class="btn-primary mt-6 w-full py-2.5" @click="registerPasskey">
          {{ passkeyBusy ? '正在绑定…' : '绑定 Passkey' }}
        </button>
        <div v-if="authError" role="alert" class="mt-4 flex items-start gap-3 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"><CircleAlert class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="break-words leading-6">{{ authError }}</p></div>
      </section>

      <section v-else-if="session && !session.elevated" class="surface-card mx-auto max-w-lg p-6">
        <div class="mb-5 flex h-10 w-10 items-center justify-center rounded-lg border border-zinc-200 bg-zinc-50"><ShieldCheck class="h-5 w-5 text-zinc-700" aria-hidden="true" /></div>
        <p class="text-xs font-medium text-zinc-500">管理员验证</p>
        <h1 class="mt-2 text-2xl font-semibold">使用 Passkey 继续</h1>
        <p class="mt-3 text-sm leading-6 text-zinc-600">验证成功后将获得十分钟管理权限，每次管理操作会刷新有效期。系统不会向普通用户提供此功能。</p>
        <button :disabled="passkeyBusy || !webAuthnSupported" class="btn-primary mt-6 w-full py-2.5" @click="authenticatePasskey">
          {{ passkeyBusy ? '正在验证…' : webAuthnSupported ? '验证 Passkey' : '当前浏览器不支持 Passkey' }}
        </button>
        <p v-if="session.passkey_count < 2" class="mt-4 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-800">当前只有一个有效凭据；验证后可通过管理员面板再绑定一个备用设备。</p>
        <div v-if="authError" role="alert" class="mt-4 flex items-start gap-3 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"><CircleAlert class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="break-words leading-6">{{ authError }}</p></div>
      </section>

      <template v-else-if="session?.elevated">
        <header class="mb-6 flex flex-wrap items-start justify-between gap-4 border-b border-zinc-200 pb-6">
          <div>
            <p class="text-xs font-medium text-zinc-500">{{ siteConfig.site_name }}</p>
            <h1 class="mt-2 text-3xl font-semibold tracking-tight">管理员面板</h1>
            <p class="mt-2 text-sm text-zinc-600">Passkey 有效期为十分钟，每次管理操作后重新计时，连续十分钟无操作将自动失效。</p>
          </div>
          <div class="flex flex-wrap gap-2">
            <button class="btn-secondary" @click="showEnrollmentForm = !showEnrollmentForm">
              {{ showEnrollmentForm ? '取消添加 Passkey' : '添加备用 Passkey' }}
            </button>
            <a v-if="safeNext" :href="safeNext" class="btn-secondary">继续前往应急管理后台</a>
          </div>
        </header>

        <section v-if="showEnrollmentForm" class="surface-card mb-6 p-5">
          <h2 class="font-semibold">添加管理员 Passkey</h2>
          <p class="mt-2 text-sm text-zinc-600">先通过 SSH 签发新的五分钟许可码，再在此设备完成注册。</p>
          <div class="mt-4 grid gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end">
            <label class="text-sm font-medium text-zinc-700">设备名称<input v-model.trim="deviceName" maxlength="100" autocomplete="off" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
            <label class="text-sm font-medium text-zinc-700">一次性许可码<input v-model.trim="enrollmentCode" maxlength="128" autocomplete="one-time-code" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 font-mono shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
            <button :disabled="passkeyBusy || !deviceName || !enrollmentCode" class="btn-primary" @click="registerPasskey">
              {{ passkeyBusy ? '正在绑定…' : '绑定 Passkey' }}
            </button>
          </div>
          <div v-if="authError" role="alert" class="mt-4 flex items-start gap-3 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"><CircleAlert class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="break-words leading-6">{{ authError }}</p></div>
        </section>

        <nav class="mb-6 flex gap-1 overflow-x-auto rounded-lg bg-zinc-100 p-1" aria-label="管理功能">
          <button v-if="session.permissions.review_resource_uploads" :aria-pressed="tab === 'uploads'" :class="tabClass('uploads')" @click="selectTab('uploads')">文件审核<span v-if="hasPendingUploads" data-pending-dot="uploads" role="img" aria-label="有待审核文件" class="absolute right-1 top-1 h-1.5 w-1.5 rounded-full bg-red-500" /></button>
          <button v-if="session.permissions.publish_announcements" :aria-pressed="tab === 'announcements'" :class="tabClass('announcements')" @click="selectTab('announcements')">公告管理</button>
          <button v-if="session.permissions.manage_resource_files || session.permissions.review_resource_uploads" :aria-pressed="tab === 'files'" :class="tabClass('files')" @click="selectTab('files')">资料管理</button>
          <button v-if="session.permissions.manage_telegram_notifications" :aria-pressed="tab === 'notifications'" :class="tabClass('notifications')" @click="selectTab('notifications')">通知设置</button>
          <button v-if="session.permissions.moderate_reports" :aria-pressed="tab === 'reports'" :class="tabClass('reports')" @click="selectTab('reports')">举报处理<span v-if="hasPendingReports" data-pending-dot="reports" role="img" aria-label="有待处理举报" class="absolute right-1 top-1 h-1.5 w-1.5 rounded-full bg-red-500" /></button>
          <button v-if="session.permissions.view_monitoring" :aria-pressed="tab === 'monitoring'" :class="tabClass('monitoring')" @click="selectTab('monitoring')">前端监控</button>
          <button v-if="session.permissions.publish_announcements" :aria-pressed="tab === 'about'" :class="tabClass('about')" @click="selectTab('about')">关于本站</button>
        </nav>

        <section v-if="!availableTabs.length" class="surface-card p-8 text-center text-zinc-500">当前账号没有管理功能权限。</section>
        <LoadError v-else-if="panelError" message="管理面板加载失败，请重试。" @retry="loadPanel" />
        <LoadingSkeleton v-else-if="panelKey && !panels[panelKey]" label="正在加载管理面板" />
        <component v-else-if="activeTab === 'monitoring'" :is="panels.monitoring" :load-session="loadSession" />
        <section v-else-if="activeTab === 'files'" class="space-y-4">
          <component v-if="panelKey === 'files'" :is="panels.files" :can-review-uploads="session.permissions.review_resource_uploads" @session-expired="loadSession" />
          <component v-else :is="panels.tools" path="/" :can-manage-files="false" :can-review-uploads="true" @session-expired="loadSession" />
        </section>
      </template>

      <!-- Keep drafts and filters until the management route unmounts. Inactive panels
           tear down their DOM and cancel reads, including during Passkey verification. -->
      <component v-if="panels.uploads" :is="panels.uploads" :active="activeTab === 'uploads'" :load-session="loadSession" :refresh-pending="refreshUploads" />
      <component v-if="panels.reports" :is="panels.reports" :active="activeTab === 'reports'" :load-session="loadSession" :refresh-pending="refreshReports" />
      <component v-if="panels.notifications" :is="panels.notifications" :active="activeTab === 'notifications'" :load-session="loadSession" />
      <component v-if="panels.announcements" :is="panels.announcements" :active="activeTab === 'announcements'" :load-session="loadSession" />
      <component v-if="panels.about" :is="panels.about" :active="activeTab === 'about'" :load-session="loadSession" />
    </div>
  </main>
</template>

<script setup lang="ts">
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import LoadError from '@/components/common/LoadError.vue'
import { siteConfig } from '@/lib/siteConfig'
import { computed, onMounted, onUnmounted, ref, shallowReactive, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { browserSupportsWebAuthn, startAuthentication, startRegistration } from '@simplewebauthn/browser'
import { CircleAlert, KeyRound, ShieldCheck } from 'lucide-vue-next'
import { api } from '@/lib/requests'
import { errorMessage } from './useSectionLoader'
import type { ManagementSession } from '@/types/api/management'

const tabNames = ['uploads', 'announcements', 'files', 'notifications', 'reports', 'monitoring', 'about'] as const
type Tab = typeof tabNames[number]

const route = useRoute()
const router = useRouter()
const loading = ref(true)
const notFound = ref(false)
const session = ref<ManagementSession | null>(null)
const authError = ref('')
const passkeyBusy = ref(false)
const webAuthnSupported = browserSupportsWebAuthn()
const enrollmentCode = ref('')
const deviceName = ref('')
const showEnrollmentForm = ref(false)
const requestedTab = () => {
  const value = route.params.section || route.query.tab
  return typeof value === 'string' && tabNames.includes(value as Tab) ? value as Tab : undefined
}
const tab = ref<Tab>(requestedTab() || 'uploads')
const sessionError = ref('')
const hasPendingReports = ref(false)
const hasPendingUploads = ref(false)
type PendingKind = 'reports' | 'uploads'
const pendingRequestVersions: Record<PendingKind, number> = { reports: 0, uploads: 0 }

const safeNext = computed(() => {
  const value = typeof route.query.next === 'string' ? route.query.next : ''
  return value.startsWith('/admin/') && !value.startsWith('//') ? value : ''
})
const availableTabs = computed<Tab[]>(() => {
  if (!session.value) return []
  const permissions = session.value.permissions
  return [
    permissions.review_resource_uploads && 'uploads',
    permissions.publish_announcements && 'announcements',
    (permissions.manage_resource_files || permissions.review_resource_uploads) && 'files',
    permissions.manage_telegram_notifications && 'notifications',
    permissions.moderate_reports && 'reports',
    permissions.view_monitoring && 'monitoring',
    permissions.publish_announcements && 'about',
  ].filter((value): value is Tab => Boolean(value))
})

const activeTab = computed(() => !sessionError.value && !notFound.value && session.value?.passkey_enrolled && session.value.elevated
  && availableTabs.value.includes(tab.value) ? tab.value : undefined)
const panelLoaders = {
  uploads: () => import('./UploadReviewPanel.vue'),
  reports: () => import('./ReportPanel.vue'),
  monitoring: () => import('./MonitoringPanel.vue'),
  notifications: () => import('./NotificationPanel.vue'),
  announcements: () => import('./AnnouncementPanel.vue'),
  about: () => import('./AboutPanel.vue'),
  files: () => import('@/components/manage/ResourceFileManager.vue'),
  tools: () => import('@/components/manage/ResourceTools.vue'),
}
type Panels = { [K in keyof typeof panelLoaders]?: Awaited<ReturnType<typeof panelLoaders[K]>>['default'] }
const panels = shallowReactive<Panels>({})
const panelKey = computed(() => activeTab.value === 'files' && !session.value?.permissions.manage_resource_files ? 'tools' : activeTab.value)
const panelError = ref(false)
let panelRequest = 0
const loadPanel = async () => {
  const key = panelKey.value
  const request = ++panelRequest
  panelError.value = false
  if (!key || panels[key]) return
  try {
    const component = (await panelLoaders[key]()).default
    if (request === panelRequest) Object.assign(panels, { [key]: component })
  } catch {
    if (request === panelRequest) panelError.value = true
  }
}
watch(panelKey, loadPanel)

const navigateToTab = (value: Tab, replace = false) => {
  const query = { ...route.query }
  delete query.tab
  if (value !== 'files') {
    delete query.tool; delete query.path; delete query.trash; delete query.readme; delete query.view
  }
  const destination = { path: `/manage/${value}`, query }
  return replace ? router.replace(destination) : router.push(destination)
}

const syncTabFromRoute = async () => {
  const requested = requestedTab() || 'uploads'
  const permitted = session.value && availableTabs.value.length
    ? availableTabs.value.includes(requested) ? requested : availableTabs.value[0]!
    : requested
  tab.value = permitted
  if (session.value && availableTabs.value.length && (route.path !== `/manage/${permitted}` || route.query.tab !== undefined)) {
    await navigateToTab(permitted, true)
  }
}

const refreshPendingIndicators = async (kinds: PendingKind[] = ['reports', 'uploads']) => {
  const currentSession = session.value
  if (!currentSession?.elevated) return
  await Promise.allSettled(kinds.map(async kind => {
    const allowed = kind === 'reports' ? currentSession.permissions.moderate_reports : currentSession.permissions.review_resource_uploads
    if (!allowed) return
    const version = ++pendingRequestVersions[kind]
    const response = kind === 'reports'
      ? await api.get({ url: '/api/management/reports/', query: { status: 'pending', page: 1, pageSize: 1 } })
      : await api.get({ url: '/api/management/uploads/', query: { status: 'pending', page: 1, pageSize: 1 } })
    if (version !== pendingRequestVersions[kind] || session.value !== currentSession) return
    if (response.status === 200) {
      const hasPending = response.content.count > 0
      if (kind === 'reports') hasPendingReports.value = hasPending
      else hasPendingUploads.value = hasPending
    } else if (response.status === 401 || response.status === 403) {
      if (kind === 'reports') hasPendingReports.value = false
      else hasPendingUploads.value = false
    }
  }))
}

const refreshUploads = () => refreshPendingIndicators(['uploads'])
const refreshReports = () => refreshPendingIndicators(['reports'])

type KeePassXCError = { code?: number; message?: string }

const keepassXCErrorHints: Record<number, string> = {
  25: '当前页面使用 http://localhost；请在 KeePassXC 主程序中打开“工具 → 设置 → 浏览器集成 → 高级”，并启用“允许将 localhost 用于 Passkey”。',
}

const withKeePassXCError = async <T>(operation: () => Promise<T>): Promise<T> => {
  const capturedExtensionError: { current: KeePassXCError | null } = { current: null }
  const captureError = (event: Event) => {
    const detail = (event as CustomEvent<unknown>).detail
    if (!detail || typeof detail !== 'object') return
    const response = detail as { publicKey?: unknown; errorCode?: unknown; errorMessage?: unknown }
    if (response.publicKey) return
    const parsedCode = typeof response.errorCode === 'number'
      ? response.errorCode
      : typeof response.errorCode === 'string' && /^\d+$/.test(response.errorCode)
        ? Number(response.errorCode)
        : undefined
    const messageParts = [
      typeof response.errorMessage === 'string' ? response.errorMessage : '',
      parsedCode === undefined ? '' : keepassXCErrorHints[parsedCode] || '',
    ].filter(Boolean)
    const captured = {
      code: parsedCode,
      message: messageParts.join('；')
        || '扩展返回了空响应；请确认 KeePassXC 数据库已解锁且浏览器扩展显示已连接。',
    }
    // KeePassXC-Browser may emit a detailed native error followed by an empty
    // fallback response. Keep the actionable error instead of overwriting it.
    if (capturedExtensionError.current?.code !== undefined && captured.code === undefined) return
    capturedExtensionError.current = captured
  }

  document.addEventListener('kpxc-passkeys-response', captureError)
  try {
    return await operation()
  } catch (error) {
    const extensionError = capturedExtensionError.current
    if (!extensionError) throw error
    const originalMessage = error instanceof Error ? error.message : 'Passkey 操作失败。'
    const code = extensionError.code === undefined ? '' : `错误码 ${extensionError.code}`
    const detail = [code, extensionError.message].filter(Boolean).join('：')
    throw new Error(detail ? `${originalMessage}（KeePassXC-Browser ${detail}）` : originalMessage)
  } finally {
    document.removeEventListener('kpxc-passkeys-response', captureError)
  }
}

const loadSession = async () => {
  loading.value = true
  sessionError.value = ''
  notFound.value = false
  try {
    const response = await api.get({ url: '/api/management/session/' })
    if (response.status === 404) { notFound.value = true; return }
    if (response.status !== 200) throw new Error()
    session.value = response.content
    await syncTabFromRoute()
  } catch { sessionError.value = '管理页面加载失败，请重试' } finally { loading.value = false }
}

const registerPasskey = async () => {
  if (!webAuthnSupported) { authError.value = '当前浏览器不支持 WebAuthn。'; return }
  passkeyBusy.value = true
  authError.value = ''
  try {
    const wasEnrolled = Boolean(session.value?.passkey_enrolled)
    const options = await api.post({
      url: '/api/management/passkeys/registration/options/',
      query: { enrollment_code: enrollmentCode.value, name: deviceName.value },
    })
    if (options.status !== 200) throw new Error(errorMessage(options.errors, '注册许可无效或已过期。'))
    const credential = await withKeePassXCError(() => startRegistration({ optionsJSON: options.content }))
    const result = await api.post({ url: '/api/management/passkeys/registration/verify/', query: { credential } })
    if (result.status !== 201) throw new Error(errorMessage(result.errors, 'Passkey 绑定失败。'))
    enrollmentCode.value = ''
    deviceName.value = ''
    showEnrollmentForm.value = false
    if (!wasEnrolled && safeNext.value) { window.location.assign(safeNext.value); return }
    await loadSession()
  } catch (error) {
    authError.value = error instanceof Error ? error.message : 'Passkey 绑定失败。'
  } finally { passkeyBusy.value = false }
}

const authenticatePasskey = async () => {
  if (!webAuthnSupported) return
  passkeyBusy.value = true
  authError.value = ''
  try {
    const options = await api.post({ url: '/api/management/passkeys/authentication/options/' })
    if (options.status !== 200) throw new Error(errorMessage(options.errors, '无法开始 Passkey 验证。'))
    const credential = await withKeePassXCError(() => startAuthentication({ optionsJSON: options.content }))
    const result = await api.post({ url: '/api/management/passkeys/authentication/verify/', query: { credential } })
    if (result.status !== 200) throw new Error(errorMessage(result.errors, 'Passkey 验证失败。'))
    if (safeNext.value) { window.location.assign(safeNext.value); return }
    await loadSession()
  } catch (error) {
    authError.value = error instanceof Error ? error.message : 'Passkey 验证失败。'
  } finally { passkeyBusy.value = false }
}

const selectTab = (value: Tab) => {
  if (session.value?.elevated && availableTabs.value.includes(value)) void navigateToTab(value)
}
const tabClass = (value: Tab) => [
  'relative inline-flex min-h-9 shrink-0 items-center justify-center rounded-md px-3 py-2 text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2',
  tab.value === value
    ? 'bg-white text-zinc-950 shadow-sm'
    : 'text-zinc-500 hover:bg-zinc-200/60 hover:text-zinc-950',
]

watch([() => route.params.section, () => route.query.tab], () => { void syncTabFromRoute() })
watch(session, () => {
  pendingRequestVersions.reports += 1; pendingRequestVersions.uploads += 1
  hasPendingReports.value = false; hasPendingUploads.value = false
  void refreshPendingIndicators()
})
onMounted(loadSession)
onUnmounted(() => { pendingRequestVersions.reports += 1; pendingRequestVersions.uploads += 1 })
</script>
