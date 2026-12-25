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
          <button v-if="session.permissions.publish_announcements" :aria-pressed="tab === 'about'" :class="tabClass('about')" @click="selectTab('about')">关于本站</button>
        </nav>

        <section v-if="tab === 'files' && (session.permissions.manage_resource_files || session.permissions.review_resource_uploads)" class="space-y-4">
          <ResourceFileManager v-if="session.permissions.manage_resource_files" :can-review-uploads="session.permissions.review_resource_uploads" @session-expired="loadSession" />
          <ResourceTools v-else-if="session.permissions.review_resource_uploads" path="/" :can-manage-files="false" :can-review-uploads="true" @session-expired="loadSession" />
        </section>
        <section v-else-if="!availableTabs.length" class="surface-card p-8 text-center text-zinc-500">当前账号没有管理功能权限。</section>

        <section v-else-if="tab === 'about'" class="surface-card p-5">
          <h2 class="font-semibold">编辑关于本站</h2>
          <p class="mt-1 text-sm text-zinc-500">正文使用与公告相同的格式，可插入链接和图片。</p>
          <LoadingSkeleton v-if="aboutLoading && !aboutLoaded" class="mt-4" label="正在加载关于本站" variant="form" />
          <template v-else>
            <div v-if="aboutError" class="mt-4 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700" role="alert">
              {{ aboutError }}
              <button type="button" class="ml-2 font-medium underline" @click="loadAbout(aboutConflict)">重试</button>
            </div>
            <label class="mt-5 block text-sm font-medium text-zinc-700">正文</label>
            <div class="mt-2"><GuestbookEditor v-model="aboutContent" appearance="shadcn" :disabled="aboutBusy || aboutLoading || Boolean(aboutError)" allow-images placeholder="输入关于本站的内容…" /></div>
            <div class="mt-5 flex flex-wrap items-center justify-end gap-3">
              <p v-if="aboutMessage" :role="aboutSucceeded ? 'status' : 'alert'" class="mr-auto flex w-full items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="aboutSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="aboutSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ aboutMessage }}</p>
              <button v-if="aboutConflict" :disabled="aboutLoading" class="btn-secondary" @click="loadAbout(true)">放弃草稿并载入最新版</button>
              <button :disabled="aboutBusy || aboutLoading || aboutConflict || Boolean(aboutError)" class="btn-primary px-5" @click="saveAbout">{{ aboutBusy ? '正在保存…' : '保存内容' }}</button>
            </div>
          </template>
        </section>

        <section v-else-if="tab === 'reports'" class="space-y-4">
          <div class="flex flex-wrap items-center justify-between gap-3">
            <div><h2 class="text-lg font-semibold tracking-tight">举报处理</h2><p class="mt-1 text-sm text-zinc-500">查看举报内容并记录处理说明。</p></div>
            <div class="grid w-full grid-cols-2 gap-2 sm:flex sm:w-auto">
              <div class="min-w-0 sm:w-32"><ShadcnSelect :value="reportStatus" :options="reportStatusOptions" aria-label="举报状态" @update:value="updateReportStatus" /></div>
              <div class="min-w-0 sm:w-36"><ShadcnSelect :value="reportBoard" :options="reportBoardOptions" aria-label="举报来源" @update:value="updateReportBoard" /></div>
            </div>
          </div>
          <LoadingSkeleton v-if="sectionLoading && !reports.length" label="正在加载举报" />
          <article v-for="report in reports" v-else :key="report.id" :inert="sectionLoading" :aria-busy="sectionLoading" class="surface-card p-5">
            <div class="flex flex-wrap items-start justify-between gap-3">
              <div><span class="rounded bg-red-100 px-2 py-1 text-xs font-medium text-red-700">{{ reasonLabel(report.reason) }}</span><span class="ml-2 text-sm text-zinc-600">#{{ report.id }} · {{ report.entry.board === 'guestbook' ? '留言板' : '公告回复' }}</span></div>
              <time class="text-xs text-zinc-500">{{ formatDate(report.created_at) }}</time>
            </div>
            <p class="mt-4 whitespace-pre-wrap rounded-lg border border-zinc-200 bg-zinc-50 p-4 text-sm leading-6 text-zinc-800">{{ report.entry.content }}</p>
            <p v-if="report.entry.parent_content" class="mt-2 text-xs text-zinc-500">回复上下文：{{ report.entry.parent_content }}</p>
            <dl class="mt-4 grid gap-2 text-sm text-zinc-600 sm:grid-cols-2">
              <div>作者：{{ report.entry.author.nickname }}（{{ report.entry.author.username }}）</div>
              <div>举报人：{{ report.reporter.nickname }}（{{ report.reporter.username }}）</div>
              <div v-if="report.detail" class="sm:col-span-2">说明：{{ report.detail }}</div>
            </dl>
            <div v-if="report.status === 'pending'" class="mt-4 flex flex-col gap-3 sm:flex-row">
              <input v-model.trim="reportNotes[report.id]" :aria-label="`举报 ${report.id} 的处理说明`" maxlength="500" class="min-w-0 flex-1 min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" placeholder="处理说明（必填）" />
              <button class="btn-secondary" @click="resolveReport(report.id, 'dismiss')">驳回举报</button>
              <button class="btn-danger" @click="resolveReport(report.id, 'remove')">移除内容</button>
            </div>
            <p v-else class="mt-4 text-sm text-zinc-600">处理说明：{{ report.handling_note }}</p>
          </article>
          <p v-if="!sectionLoading && !sectionError && !reports.length" class="py-16 text-center text-zinc-500">没有符合条件的举报。</p>
          <div v-if="reportMaxPage > 1" class="flex justify-center pt-2"><ReviewPagination :page="reportPage" :page-count="reportMaxPage" @update:page="loadReports" /></div>
        </section>

        <section v-else-if="tab === 'announcements'" class="space-y-4">
          <div class="surface-card p-5">
            <div class="flex flex-wrap items-start justify-between gap-3">
              <div>
                <h2 class="font-semibold">{{ editingAnnouncementId === null ? '发布公告' : '编辑公告' }}</h2>
                <p class="mt-1 text-sm text-zinc-500">优先级越高越靠前；相同优先级按更新时间倒序。</p>
              </div>
              <button v-if="editingAnnouncementId !== null" type="button" :disabled="announcementLocked" class="btn-secondary" @click="cancelAnnouncementEdit">取消编辑</button>
            </div>
            <div class="mt-5 grid gap-4 sm:grid-cols-[minmax(0,1fr)_10rem]">
              <label class="block text-sm font-medium text-zinc-700">标题
                <input v-model.trim="announcementTitle" :disabled="announcementLocked" maxlength="100" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:bg-zinc-100" />
              </label>
              <label class="block text-sm font-medium text-zinc-700">优先级
                <input v-model.number="announcementPriority" :disabled="announcementLocked" type="number" min="-100" max="100" step="1" class="mt-2 w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:bg-zinc-100" />
              </label>
            </div>
            <label class="mt-5 block text-sm font-medium text-zinc-700">正文</label>
            <div class="mt-2"><GuestbookEditor v-model="announcementContent" appearance="shadcn" :disabled="announcementLocked" allow-images placeholder="输入公告内容…" /></div>
            <section v-if="announcementConflict" aria-label="公告版本对照" class="mt-4 space-y-3 rounded-lg border border-amber-200 bg-amber-50 p-4 text-sm text-amber-950">
              <p role="alert">公告已被其他管理员修改。已保留你的草稿，请核对最新版后再保存。</p>
              <template v-if="latestAnnouncement">
                <div class="max-h-72 space-y-2 overflow-y-auto rounded-md border border-amber-200 bg-white p-3 text-zinc-800 [overflow-wrap:anywhere]">
                  <h3 class="font-medium">最新版（只读） · {{ latestAnnouncement.title }}</h3>
                  <p class="text-xs text-zinc-600">{{ latestAnnouncement.is_visible ? '已发布' : '已隐藏' }} · 优先级 {{ latestAnnouncement.priority }} · 更新于 {{ formatDate(latestAnnouncement.updated_at) }}</p>
                  <div class="prose prose-sm max-w-none" v-html="sanitizeAnnouncementHtml(latestAnnouncement.content)" />
                </div>
                <p v-if="overlappingFields.length">双方都修改了{{ overlappingFields.join('、') }}。合并后，这些字段会保留你的版本。</p>
                <p>合并会保留你改过的字段，其他字段采用最新版。核对后仍需点击「保存修改」。</p>
                <div class="flex flex-wrap gap-2">
                  <button type="button" class="btn-secondary" :disabled="announcementLocked" @click="mergeAnnouncement">合并到草稿</button>
                  <button type="button" class="btn-secondary" :disabled="announcementLocked" @click="reloadAnnouncement">载入最新版</button>
                </div>
              </template>
              <p v-else-if="announcementConflict.error">{{ announcementConflict.error }} <button type="button" :disabled="announcementLocked" class="underline" @click="checkAnnouncementConflict()">重新核对</button></p>
              <p v-else role="status">正在读取最新版…</p>
            </section>
            <div class="mt-5 flex flex-wrap items-center justify-end gap-3">
              <p v-if="announcementMessage" :role="announcementSucceeded ? 'status' : 'alert'" class="mr-auto flex w-full items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="announcementSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="announcementSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ announcementMessage }}</p>
              <button :disabled="announcementLocked || !!announcementConflict" class="btn-primary px-5" @click="saveAnnouncement">
                {{ announcementBusy ? '正在保存…' : editingAnnouncementId === null ? '发布公告' : '保存修改' }}
              </button>
            </div>
          </div>

          <div class="surface-card p-5">
            <div class="flex flex-wrap items-center justify-between gap-3">
              <h2 class="font-semibold">公告列表</h2>
              <div class="w-32"><ShadcnSelect :value="announcementVisibility" :options="announcementVisibilityOptions" aria-label="公告状态" :disabled="announcementLocked" @update:value="updateAnnouncementVisibility" /></div>
            </div>
            <LoadingSkeleton v-if="sectionLoading && !announcements.length" class="mt-4" label="正在加载公告" />
            <div v-else-if="announcements.length" class="mt-4 divide-y divide-zinc-200 rounded-xl border border-zinc-200">
              <article v-for="announcement in announcements" :key="announcement.id" :inert="sectionLoading" :aria-busy="sectionLoading" class="p-4">
                <div class="flex flex-wrap items-start justify-between gap-3">
                  <div class="min-w-0">
                    <h3 class="truncate font-medium text-zinc-900">{{ announcement.title || '公告' }}</h3>
                    <p class="mt-1 text-xs text-zinc-500">优先级 {{ announcement.priority }} · 更新于 {{ formatDate(announcement.updated_at) }}</p>
                    <p v-if="protectAnnouncement(announcement)" class="mt-1 text-xs text-amber-800">请先保存或取消编辑，再更改这条公告的状态。</p>
                  </div>
                  <div class="flex flex-wrap gap-2">
                    <button type="button" class="btn-secondary min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="editAnnouncement(announcement)">编辑</button>
                    <button type="button" class="btn-secondary min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="changeAnnouncementState(announcement, 'visibility')">{{ announcement.is_visible ? '隐藏' : '发布' }}</button>
                    <button v-if="!announcement.is_visible" type="button" class="btn-danger min-h-9 px-3 py-1" :disabled="announcementLocked || protectAnnouncement(announcement)" @click="changeAnnouncementState(announcement, 'delete')">删除</button>
                  </div>
                </div>
                <div v-if="actionConflictId === announcement.id" class="mt-3 max-h-72 overflow-y-auto rounded-md bg-amber-50 p-3 text-sm [overflow-wrap:anywhere]">
                  <p class="mb-2 font-medium text-amber-950">最新版（只读）</p>
                  <div class="prose prose-sm max-w-none" v-html="sanitizeAnnouncementHtml(announcement.content)" />
                </div>
              </article>
            </div>
            <p v-else-if="!sectionError" class="py-12 text-center text-zinc-500">没有{{ announcementVisibility === 'published' ? '已发布' : '已隐藏' }}的公告。</p>
            <div v-if="announcementMaxPage > 1" class="mt-5 flex justify-center"><ReviewPagination :page="announcementPage" :page-count="announcementMaxPage" @update:page="loadAnnouncements" /></div>
          </div>
        </section>

        <section v-else-if="tab === 'notifications' && session.permissions.manage_telegram_notifications" class="surface-card p-5">
          <NotificationTests @session-expired="loadSession" />
          <div class="mt-6 border-t border-zinc-200 pt-5">
            <h2 class="font-semibold">Telegram 事件通知</h2>
            <p class="mt-2 text-sm text-zinc-600">选择要发到管理群组的事件。开关不影响站内通知和测试消息。</p>
          </div>
          <p v-if="telegramMessage" :role="telegramSucceeded ? 'status' : 'alert'" class="mt-4 flex items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="telegramSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="telegramSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ telegramMessage }}</p>
          <LoadingSkeleton v-if="sectionLoading && !telegramLoaded" label="正在加载通知设置" variant="form" />
          <div v-else class="mt-5 divide-y divide-zinc-200 rounded-xl border border-zinc-200">
            <div v-for="item in telegramSwitches" :key="item.key" class="flex items-center justify-between gap-4 p-4">
              <span><span class="block text-sm font-medium text-zinc-900">{{ item.label }}</span><span class="mt-1 block text-xs leading-5 text-zinc-500">{{ item.description }}</span></span>
              <SwitchRoot v-model="telegramSettings[item.key]" :aria-label="item.label" :disabled="telegramBusy" class="inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border-2 border-transparent transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:bg-zinc-950 data-[state=unchecked]:bg-zinc-200">
                <SwitchThumb class="pointer-events-none block h-5 w-5 rounded-full bg-white shadow-sm transition-transform data-[state=checked]:translate-x-5 data-[state=unchecked]:translate-x-0" />
              </SwitchRoot>
            </div>
          </div>
          <div class="mt-5 flex justify-end">
            <button :disabled="telegramBusy || sectionLoading" class="btn-primary px-5" @click="saveTelegramSettings">{{ telegramBusy ? '正在保存…' : '保存设置' }}</button>
          </div>
        </section>

        <section v-else-if="tab === 'uploads'" class="space-y-4">
          <div class="flex flex-wrap items-center justify-between gap-3"><h2 class="text-lg font-semibold tracking-tight">投稿审核</h2><div class="w-36"><ShadcnSelect :value="uploadStatus" :options="uploadStatusOptions" aria-label="审核状态" @update:value="updateUploadStatus" /></div></div>
          <LoadingSkeleton v-if="sectionLoading && !uploads.length" label="正在加载投稿" />
          <article v-for="upload in uploads" v-else :key="`${upload.id}-${upload.revision}-${upload.status}`" :inert="sectionLoading || upload.saving" :aria-busy="sectionLoading || upload.saving" class="surface-card p-5">
            <div class="flex flex-wrap items-start justify-between gap-3">
              <div><h2 class="font-semibold">投稿 #{{ upload.id }}</h2><p class="mt-1 text-sm text-zinc-600"><template v-if="upload.uploaded_by">{{ upload.uploaded_by.nickname }}（{{ upload.uploaded_by.username }}）</template><template v-else>匿名投稿</template> · {{ upload.total_size_display }}</p></div>
              <span class="rounded bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-700">{{ uploadStatusLabel(upload.status) }}</span>
            </div>
            <div class="mt-4 space-y-2 rounded-lg border border-zinc-200 bg-zinc-50 p-4 text-sm">
              <template v-for="file in upload.files" :key="file.id">
                <span v-if="upload.status === 'approved' || upload.files_deleted_at" class="block">{{ file.relative_path }} · {{ file.size_display }}</span>
                <a v-else :href="`/api/management/uploads/files/${file.id}/download/`" class="text-link block">{{ file.relative_path }} · {{ file.size_display }}</a>
              </template>
            </div>
            <div v-if="upload.status === 'approved' && toSafeExternalUrl(upload.resource_url)" class="mt-4">
              <p class="text-xs font-medium text-zinc-500">主站目录</p>
              <a
                :href="toSafeExternalUrl(upload.resource_url) ?? undefined"
                target="_blank"
                rel="noopener noreferrer"
                class="text-link mt-1 block break-all text-sm"
              >{{ displayResourceUrl(upload.resource_url) }}</a>
            </div>
            <p v-if="upload.status === 'rejected' && upload.rejection_reason" class="mt-4 whitespace-pre-wrap break-words text-sm text-red-700">拒绝理由：{{ upload.rejection_reason }}</p>
            <div v-if="upload.status === 'pending' || upload.status === 'publish_failed'" class="mt-4 grid gap-3">
              <label class="text-sm font-medium text-zinc-700">最终目录<input v-model.trim="upload.destination" maxlength="2048" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
              <label class="text-sm font-medium text-zinc-700">拒绝理由<input v-model.trim="upload.reason" maxlength="2000" class="mt-1 block w-full min-h-10 rounded-md border border-zinc-200 bg-white px-3 py-2 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" /></label>
              <div class="flex justify-end gap-3">
                <button class="inline-flex min-h-10 items-center justify-center rounded-md border border-red-200 bg-white px-4 py-2 text-sm font-medium text-red-700 shadow-sm transition-colors hover:bg-red-50" @click="reviewUpload(upload, 'reject')">拒绝</button>
                <button class="btn-primary" @click="reviewUpload(upload, upload.status === 'publish_failed' ? 'retry' : 'approve')">{{ upload.status === 'publish_failed' ? '重新发布' : '通过并发布' }}</button>
              </div>
            </div>
            <p v-if="upload.publish_error" class="mt-3 text-sm text-red-700">发布错误：{{ upload.publish_error }}</p>
          </article>
          <p v-if="!sectionLoading && !sectionError && !uploads.length" class="py-16 text-center text-zinc-500">没有符合条件的投稿。</p>
          <div v-if="uploadMaxPage > 1" class="flex justify-center pt-2"><ReviewPagination :page="uploadPage" :page-count="uploadMaxPage" @update:page="loadUploads" /></div>
        </section>

        <div v-if="sectionError" role="alert" class="mt-4 flex items-start gap-3 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"><CircleAlert class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" /><p class="break-words leading-6">{{ sectionError }}</p><button v-if="sectionLoadFailed" type="button" :disabled="sectionLoading" class="shrink-0 rounded px-2 py-1 underline disabled:opacity-50" @click="retrySection">重试</button></div>
      </template>
    </div>
  </main>
</template>

<script setup lang="ts">
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import LoadError from '@/components/common/LoadError.vue'
import { siteConfig } from '@/lib/siteConfig'
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { browserSupportsWebAuthn, startAuthentication, startRegistration } from '@simplewebauthn/browser'
import { CheckCircle2, CircleAlert, KeyRound, ShieldCheck } from 'lucide-vue-next'
import { SwitchRoot, SwitchThumb } from 'reka-ui'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import GuestbookEditor from '@/components/guestbook/GuestbookEditor.vue'
import NotificationTests from '@/components/manage/NotificationTests.vue'
import ResourceTools from '@/components/manage/ResourceTools.vue'
import ResourceFileManager from '@/components/manage/ResourceFileManager.vue'
import { api } from '@/lib/requests'
import { sanitizeAnnouncementHtml } from '@/lib/guestbook'
import { toSafeExternalUrl } from '@/lib/security'
import type { GuestbookEntry } from '@/types/api/guestbook'
import type { ManagementReport, ManagementSession, TelegramNotificationSettings } from '@/types/api/management'
import type { ResourceUploadRequest } from '@/types/api/resourceUpload'

type Tab = 'about' | 'reports' | 'announcements' | 'uploads' | 'files' | 'notifications'

const route = useRoute()
const router = useRouter()
const message = useShadcnToast()
const dialog = useShadcnDialog()
const loading = ref(true)
const notFound = ref(false)
const session = ref<ManagementSession | null>(null)
const authError = ref('')
const passkeyBusy = ref(false)
const webAuthnSupported = browserSupportsWebAuthn()
const enrollmentCode = ref('')
const deviceName = ref('')
const showEnrollmentForm = ref(false)
const tabNames: Tab[] = ['uploads', 'announcements', 'files', 'notifications', 'reports', 'about']
const requestedTab = () => {
  const value = route.params.section || route.query.tab
  return typeof value === 'string' && tabNames.includes(value as Tab) ? value as Tab : undefined
}
const tab = ref<Tab>(requestedTab() || 'uploads')
const sectionLoading = ref(false)
const sectionLoadFailed = ref(false)
const sessionError = ref('')
const aboutLoaded = ref(false)
const telegramLoaded = ref(false)
const sectionError = ref('')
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
    permissions.publish_announcements && 'about',
  ].filter((value): value is Tab => Boolean(value))
})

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

const errorMessage = (errors: Array<{ err_msg: string }> | undefined, fallback: string) => errors?.[0]?.err_msg || fallback

const displayResourceUrl = (rawUrl: unknown) => {
  const safeUrl = toSafeExternalUrl(rawUrl)
  if (!safeUrl) return ''
  try {
    return decodeURIComponent(safeUrl)
  } catch {
    return safeUrl
  }
}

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

const aboutContent = ref('')
const aboutConflict = ref(false)
let aboutVersion: string | null = null
let savedAbout = ''
const aboutLoading = ref(false)
const aboutBusy = ref(false)
const aboutError = ref('')
const aboutMessage = ref('')
const aboutSucceeded = ref(false)
let aboutRequestVersion = 0

watch(aboutContent, content => {
  if (aboutSucceeded.value && content !== savedAbout) aboutMessage.value = ''
})

const loadAbout = async (discard = false) => {
  if (aboutBusy.value || (!discard && aboutLoaded.value && savedAbout !== aboutContent.value)) return
  const requestVersion = ++aboutRequestVersion
  aboutLoading.value = true
  aboutError.value = ''
  sectionError.value = ''
  try {
    const response = await api.get({ url: '/api/management/about/' })
    if (requestVersion !== aboutRequestVersion) return
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '关于本站加载失败。'))
    aboutVersion = response.content.about.update_time
    savedAbout = response.content.about.content
    aboutContent.value = savedAbout
    aboutConflict.value = false
    aboutMessage.value = ''
    aboutLoaded.value = true
  } catch (error) {
    if (requestVersion !== aboutRequestVersion) return
    aboutError.value = error instanceof Error ? error.message : '关于本站加载失败。'
  } finally {
    if (requestVersion === aboutRequestVersion) aboutLoading.value = false
  }
}

const saveAbout = async () => {
  if (aboutBusy.value || aboutError.value || aboutLoading.value || aboutConflict.value || !aboutLoaded.value) return
  aboutBusy.value = true
  aboutMessage.value = ''
  aboutSucceeded.value = false
  try {
    const response = await api.put({ url: '/api/management/about/', query: { content: aboutContent.value, expected_update_time: aboutVersion } })
    if (response.status === 403) { await loadSession(); return }
    aboutConflict.value = response.status === 409
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '关于本站保存失败。'))
    aboutVersion = response.content.about.update_time
    savedAbout = response.content.about.content
    aboutContent.value = savedAbout
    aboutSucceeded.value = true
    aboutMessage.value = '内容已保存。'
  } catch (error) {
    aboutMessage.value = error instanceof Error ? error.message : '关于本站保存失败。'
  } finally { aboutBusy.value = false }
}

const reports = ref<ManagementReport[]>([])
const reportStatus = ref<'pending' | 'dismissed' | 'removed'>('pending')
const reportBoard = ref<'' | 'guestbook' | 'announcement'>('')
const reportStatusOptions = [{ value: 'pending', label: '待处理' }, { value: 'dismissed', label: '已驳回' }, { value: 'removed', label: '已移除' }]
const reportBoardOptions = [{ value: '', label: '全部来源' }, { value: 'guestbook', label: '留言板' }, { value: 'announcement', label: '公告回复' }]
const updateReportStatus = (value: string | number | null) => {
  if (value !== 'pending' && value !== 'dismissed' && value !== 'removed') return
  reportStatus.value = value
  void loadReports(1)
}
const updateReportBoard = (value: string | number | null) => {
  if (value !== '' && value !== 'guestbook' && value !== 'announcement') return
  reportBoard.value = value
  void loadReports(1)
}
const reportPage = ref(1)
const reportMaxPage = ref(1)
const reportNotes = reactive<Record<number, string>>({})
let reportRequestVersion = 0
let reportKey = ''
let reportRetryPage = 1

const loadReports = async (page = 1) => {
  reportRetryPage = page
  const version = ++reportRequestVersion
  const key = JSON.stringify([page, reportStatus.value, reportBoard.value])
  if (key !== reportKey) reports.value = []
  reportKey = key
  sectionLoading.value = true; sectionError.value = ''; sectionLoadFailed.value = false
  try {
    const response = await api.get({ url: '/api/management/reports/', query: { status: reportStatus.value, board: reportBoard.value || undefined, page, pageSize: 10 } })
    if (version !== reportRequestVersion || tab.value !== 'reports') return
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '举报加载失败。'))
    reports.value = response.content.results
    reportPage.value = response.content.page
    reportMaxPage.value = response.content.max_page
  } catch (error) {
    if (version === reportRequestVersion && tab.value === 'reports') sectionLoadFailed.value = true
    if (version === reportRequestVersion && tab.value === 'reports') sectionError.value = error instanceof Error ? error.message : '举报加载失败。'
  } finally {
    if (version === reportRequestVersion && tab.value === 'reports') sectionLoading.value = false
  }
}

const resolveReport = async (id: number, decision: 'dismiss' | 'remove') => {
  const note = reportNotes[id]?.trim()
  if (!note) { sectionError.value = '请先填写处理说明。'; return }
  if (decision === 'remove' && !(await dialog.confirm({ title: '移除举报内容', description: '确定移除该内容并处理它的全部待处理举报吗？', confirmText: '移除内容', destructive: true }))) return
  const response = await api.post({ url: '/api/management/reports/:id/resolve/', params: { id }, query: { decision, note } })
  if (response.status === 403) { await loadSession(); return }
  if (response.status === 409 && tab.value === 'reports') {
    await Promise.allSettled([loadReports(reportPage.value), refreshPendingIndicators(['reports'])])
    if (tab.value === 'reports') message.info('该举报已被处理，列表已刷新。')
    return
  }
  if (response.status !== 200) { sectionError.value = errorMessage(response.errors, '处理举报失败。'); return }
  await Promise.allSettled([loadReports(reportPage.value), refreshPendingIndicators(['reports'])])
}

const announcementTitle = ref('')
const announcementContent = ref('')
const announcementPriority = ref(0)
const originalAnnouncement = ref<GuestbookEntry>()
const editingAnnouncementId = computed(() => originalAnnouncement.value?.id ?? null)
const announcementConflict = ref<{ latest?: GuestbookEntry; error?: string }>()
const latestAnnouncement = computed(() => announcementConflict.value?.latest)
const announcementBusy = ref(false)
const announcementMessage = ref('')
const announcementSucceeded = ref(false)
const announcements = ref<GuestbookEntry[]>([])
const announcementVisibility = ref<'published' | 'hidden'>('published')
const announcementVisibilityOptions = [{ value: 'published', label: '已发布' }, { value: 'hidden', label: '已隐藏' }]
const updateAnnouncementVisibility = (value: string | number | null) => {
  if (value !== 'published' && value !== 'hidden') return
  announcementVisibility.value = value
  void loadAnnouncements(1)
}
const announcementPage = ref(1)
const announcementMaxPage = ref(1)
const announcementActionId = ref<number | null>(null)
const actionConflictId = ref<number | null>(null)
const announcementLocked = computed(() => announcementBusy.value || announcementActionId.value !== null)
let announcementSubmissionId = crypto.randomUUID()
let announcementRequestVersion = 0
let announcementKey = ''
let announcementRetryPage = 1

const changedFields = computed(() => {
  const original = originalAnnouncement.value
  const content = announcementContent.value === '<p></p>' ? '' : announcementContent.value
  return {
    title: announcementTitle.value !== (original?.title ?? ''),
    content: content !== (original?.content ?? ''),
    priority: announcementPriority.value !== (original?.priority ?? 0),
  }
})
const announcementDirty = computed(() => Object.values(changedFields.value).some(Boolean))
const protectAnnouncement = (entry: GuestbookEntry) =>
  entry.id === editingAnnouncementId.value && (announcementDirty.value || !!announcementConflict.value)
const overlappingFields = computed(() => {
  const original = originalAnnouncement.value
  const latest = latestAnnouncement.value
  const fields: string[] = []
  if (!original || !latest) return fields
  if (changedFields.value.title && original.title !== latest.title && announcementTitle.value !== latest.title) fields.push('标题')
  if (changedFields.value.content && original.content !== latest.content && announcementContent.value !== latest.content) fields.push('正文')
  if (changedFields.value.priority && original.priority !== latest.priority && announcementPriority.value !== latest.priority) fields.push('优先级')
  return fields
})

watch([announcementTitle, announcementContent, announcementPriority], () => {
  if (announcementSucceeded.value) announcementMessage.value = ''
}, { flush: 'sync' })

const setAnnouncementEditor = (entry?: GuestbookEntry) => {
  originalAnnouncement.value = entry
  actionConflictId.value = null
  announcementConflict.value = undefined
  announcementTitle.value = entry?.title ?? ''
  announcementContent.value = entry?.content ?? ''
  announcementPriority.value = entry?.priority ?? 0
  announcementSucceeded.value = false
  announcementMessage.value = ''
  announcementSubmissionId = crypto.randomUUID()
}

let discardAnnouncement: Promise<boolean> | undefined
const canLeaveAnnouncement = () => {
  if (!announcementDirty.value) return true
  if (announcementLocked.value) return false
  discardAnnouncement ??= dialog.confirm({
    title: '放弃公告草稿？',
    description: '当前未保存的标题、正文和优先级修改将丢失。',
    confirmText: '放弃修改', cancelText: '继续编辑', destructive: true,
  }).finally(() => { discardAnnouncement = undefined })
  return discardAnnouncement
}
onBeforeRouteLeave(canLeaveAnnouncement)
const warnUnsavedAnnouncement = (event: BeforeUnloadEvent) => {
  if (!announcementDirty.value) return
  event.preventDefault()
  event.returnValue = true
}
onMounted(() => window.addEventListener('beforeunload', warnUnsavedAnnouncement))
onUnmounted(() => window.removeEventListener('beforeunload', warnUnsavedAnnouncement))

const editAnnouncement = async (entry: GuestbookEntry) => {
  if (announcementLocked.value || protectAnnouncement(entry)) return
  if (!announcementDirty.value || await canLeaveAnnouncement()) setAnnouncementEditor(entry)
}
const cancelAnnouncementEdit = async () => {
  if (!announcementLocked.value && await canLeaveAnnouncement()) setAnnouncementEditor()
}
const reloadAnnouncement = async () => {
  const latest = latestAnnouncement.value
  if (latest && !announcementLocked.value && await canLeaveAnnouncement()) setAnnouncementEditor(latest)
}
const mergeAnnouncement = () => {
  const latest = latestAnnouncement.value
  if (!latest || announcementLocked.value) return
  const changes = changedFields.value
  if (!changes.title) announcementTitle.value = latest.title ?? ''
  if (!changes.content) announcementContent.value = latest.content
  if (!changes.priority) announcementPriority.value = latest.priority
  originalAnnouncement.value = latest
  announcementConflict.value = undefined
  announcementMessage.value = ''
}

const loadAnnouncements = async (page = 1) => {
  announcementRetryPage = page
  const key = JSON.stringify([page, announcementVisibility.value])
  if (key !== announcementKey) announcements.value = []
  announcementKey = key
  const requestVersion = ++announcementRequestVersion
  const visibility = announcementVisibility.value
  sectionLoading.value = true; sectionError.value = ''; sectionLoadFailed.value = false
  try {
    const response = await api.get({
      url: '/api/management/announcements/',
      query: { visibility, page, pageSize: 10 },
    })
    if (requestVersion !== announcementRequestVersion) return
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '公告加载失败。'))
    announcements.value = response.content.results
    announcementPage.value = response.content.page
    announcementMaxPage.value = response.content.max_page
    return response.content.results
  } catch (error) {
    if (requestVersion !== announcementRequestVersion) return
    sectionLoadFailed.value = true
    sectionError.value = error instanceof Error ? error.message : '公告加载失败。'
  } finally {
    if (requestVersion === announcementRequestVersion) sectionLoading.value = false
  }
}

const checkAnnouncementConflict = async (refreshList = false) => {
  const original = originalAnnouncement.value
  if (!original) return
  announcementConflict.value = {}
  const conflict = announcementConflict.value
  const isNewVersion = (entry: GuestbookEntry) => entry.id === original.id && entry.updated_at !== original.updated_at
  try {
    const page = refreshList && tab.value === 'announcements' ? await loadAnnouncements(announcementPage.value) : undefined
    const latest = page?.find(isNewVersion)
    if (latest) { conflict.latest = latest; return }
    // A priority or visibility change can move this entry off the current page.
    const response = await api.get({ url: '/api/management/announcements/', query: { id: original.id } })
    if (response.status === 403) await loadSession()
    if (response.status !== 200) throw new Error()
    conflict.latest = response.content.results.find(isNewVersion)
    if (!conflict.latest) conflict.error = '未找到更新的公告，可能已被删除。'
  } catch {
    conflict.error = '暂时无法读取最新版。'
  }
}

const saveAnnouncement = async () => {
  if (announcementLocked.value || announcementConflict.value) return
  announcementSucceeded.value = false
  const operation = {
    original: originalAnnouncement.value,
    title: announcementTitle.value,
    content: announcementContent.value,
    priority: announcementPriority.value,
    submissionId: announcementSubmissionId,
  }
  if (!operation.title || !operation.content) { announcementMessage.value = '标题和正文不能为空。'; return }
  if (!Number.isInteger(operation.priority) || operation.priority < -100 || operation.priority > 100) {
    announcementSucceeded.value = false
    announcementMessage.value = '优先级必须是 -100 到 100 之间的整数。'
    return
  }
  announcementBusy.value = true; announcementMessage.value = ''
  try {
    const response = !operation.original
      ? await api.post({
          url: '/api/management/announcements/',
          query: { title: operation.title, content: operation.content, priority: operation.priority, submission_id: operation.submissionId },
        })
      : await api.put({
          url: '/api/management/announcements/:id/',
          params: { id: operation.original.id },
          query: { title: operation.title, content: operation.content, priority: operation.priority, expected_updated_at: operation.original.updated_at },
        })
    if (response.status === 403) { await loadSession(); return }
    if (response.status === 409 && operation.original) {
      void checkAnnouncementConflict(true)
      return
    }
    if (response.status !== 200 && response.status !== 201) throw new Error(errorMessage(response.errors, '公告发布失败。'))
    setAnnouncementEditor()
    announcementSucceeded.value = true
    announcementMessage.value = !operation.original
      ? ('created' in response.content && response.content.created ? '公告已发布。' : '该公告已经发布。')
      : '公告已更新。'
    if (tab.value === 'announcements') await loadAnnouncements(announcementPage.value)
  } catch (error) { announcementSucceeded.value = false; announcementMessage.value = error instanceof Error ? error.message : '公告发布失败。' } finally { announcementBusy.value = false }
}

const changeAnnouncementState = async (announcement: GuestbookEntry, action: 'visibility' | 'delete') => {
  if (announcementLocked.value || protectAnnouncement(announcement)) return
  // The list can refresh independently while an older body is still open.
  const original = originalAnnouncement.value
  if (original?.id === announcement.id && original.updated_at !== announcement.updated_at) {
    announcementSucceeded.value = false
    announcementMessage.value = '编辑区与列表中的公告版本不同，请点击「编辑」核对最新版后再操作。'
    return
  }
  if (action === 'delete') {
    if (announcement.is_visible) return
    const confirmed = await dialog.confirm({
      title: '删除公告',
      description: '确定从公告管理中移除这条已隐藏的公告吗？移除后无法在管理界面恢复。',
      confirmText: '删除公告', destructive: true,
    })
    if (!confirmed || announcementLocked.value || protectAnnouncement(announcement)) return
  }
  announcementActionId.value = announcement.id
  actionConflictId.value = null
  announcementMessage.value = ''
  announcementSucceeded.value = false
  const nextPage = announcements.value.length === 1 && announcementPage.value > 1 ? announcementPage.value - 1 : announcementPage.value
  const label = action === 'delete' ? '删除' : announcement.is_visible ? '隐藏' : '发布'
  const params = { id: announcement.id }
  const version = { expected_updated_at: announcement.updated_at }
  try {
    const response = action === 'delete'
      ? await api.delete({ url: '/api/management/announcements/:id/', params, query: version })
      : await api.post({
          url: '/api/management/announcements/:id/visibility/', params,
          query: { visible: !announcement.is_visible, ...version },
        })
    if (response.status === 403) { await loadSession(); return }
    if (response.status === 409 || response.status === 404) {
      // Never repeat a destructive action against an unseen version.
      const page = tab.value === 'announcements' ? await loadAnnouncements(announcementPage.value) : undefined
      const latest = page?.find(entry => entry.id === announcement.id)
      if (page && editingAnnouncementId.value === announcement.id && !protectAnnouncement(announcement)) {
        setAnnouncementEditor(latest)
      }
      actionConflictId.value = latest?.id ?? null
      announcementMessage.value = `「${announcement.title}」已更改或移除，本次未${label}。请核对最新版后再操作。`
      return
    }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, `公告${label}失败。`))
    if (editingAnnouncementId.value === announcement.id) setAnnouncementEditor()
    announcementSucceeded.value = true
    announcementMessage.value = `公告已${label}。`
    if (tab.value === 'announcements') await loadAnnouncements(nextPage)
  } catch (error) {
    announcementSucceeded.value = false
    announcementMessage.value = error instanceof Error ? error.message : `公告${label}失败。`
  } finally { announcementActionId.value = null }
}

const telegramSettings = reactive<TelegramNotificationSettings>({
  user_registration_enabled: true,
  guestbook_entry_enabled: true,
  course_review_enabled: true,
  reply_enabled: true,
})
const telegramSwitches: Array<{ key: keyof TelegramNotificationSettings; label: string; description: string }> = [
  { key: 'user_registration_enabled', label: '用户注册', description: '新用户提交注册并创建账号时通知。' },
  { key: 'guestbook_entry_enabled', label: '发表留言', description: '用户在留言板发布新的顶层留言时通知。' },
  { key: 'course_review_enabled', label: '发表课程评价', description: '用户发布新的课程评价时通知；编辑评价不重复通知。' },
  { key: 'reply_enabled', label: '发表回复', description: '留言、公告或课程评价出现新回复时通知。' },
]
const telegramBusy = ref(false)
const telegramMessage = ref('')
const telegramSucceeded = ref(false)

const loadTelegramSettings = async () => {
  sectionLoading.value = true; sectionError.value = ''; sectionLoadFailed.value = false; telegramMessage.value = ''
  try {
    const response = await api.get({ url: '/api/management/notifications/telegram/' })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, 'Telegram 通知设置加载失败。'))
    Object.assign(telegramSettings, response.content)
    telegramLoaded.value = true
  } catch (error) { sectionLoadFailed.value = true; sectionError.value = error instanceof Error ? error.message : 'Telegram 通知设置加载失败。' } finally { sectionLoading.value = false }
}

const saveTelegramSettings = async () => {
  telegramBusy.value = true; telegramMessage.value = ''
  try {
    const response = await api.post({ url: '/api/management/notifications/telegram/', query: { ...telegramSettings } })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, 'Telegram 通知设置保存失败。'))
    Object.assign(telegramSettings, response.content)
    telegramLoaded.value = true
    telegramSucceeded.value = true; telegramMessage.value = '设置已保存。'
  } catch (error) { telegramSucceeded.value = false; telegramMessage.value = error instanceof Error ? error.message : 'Telegram 通知设置保存失败。' } finally { telegramBusy.value = false }
}

type UploadRow = ResourceUploadRequest & { destination: string; reason: string; saving: boolean }
const uploads = ref<UploadRow[]>([])
const uploadStatus = ref<ResourceUploadRequest['status'] | ''>('pending')
const uploadStatusOptions = [{ value: 'pending', label: '待审核' }, { value: 'publish_failed', label: '发布失败' }, { value: 'publishing', label: '发布中' }, { value: 'rejected', label: '已拒绝' }, { value: 'approved', label: '已通过' }, { value: '', label: '全部状态' }]
const updateUploadStatus = (value: string | number | null) => {
  if (value !== '' && value !== 'pending' && value !== 'publish_failed' && value !== 'publishing' && value !== 'rejected' && value !== 'approved') return
  uploadStatus.value = value
  void loadUploads(1)
}
const uploadPage = ref(1)
const uploadMaxPage = ref(1)
let uploadRequestVersion = 0
let uploadKey = ''
let uploadRetryPage = 1

const loadUploads = async (page = 1) => {
  uploadRetryPage = page
  const version = ++uploadRequestVersion
  const key = JSON.stringify([page, uploadStatus.value])
  if (key !== uploadKey) uploads.value = []
  uploadKey = key
  sectionLoading.value = true; sectionError.value = ''; sectionLoadFailed.value = false
  try {
    const response = await api.get({ url: '/api/management/uploads/', query: { status: uploadStatus.value || undefined, page, pageSize: 10 } })
    if (version !== uploadRequestVersion || tab.value !== 'uploads') return
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '投稿加载失败。'))
    uploads.value = response.content.results.map(upload => {
      const current = uploads.value.find(row => row.id === upload.id && row.revision === upload.revision && row.status === upload.status)
      return current ? Object.assign(current, upload) : { ...upload, destination: upload.target_path, reason: '', saving: false }
    })
    uploadPage.value = response.content.page; uploadMaxPage.value = response.content.max_page
  } catch (error) {
    if (version === uploadRequestVersion && tab.value === 'uploads') sectionLoadFailed.value = true
    if (version === uploadRequestVersion && tab.value === 'uploads') sectionError.value = error instanceof Error ? error.message : '投稿加载失败。'
  } finally {
    if (version === uploadRequestVersion && tab.value === 'uploads') sectionLoading.value = false
  }
}

const reviewUpload = async (upload: UploadRow, action: 'approve' | 'reject' | 'retry') => {
  if (upload.saving) return
  if (action === 'reject' && !upload.reason.trim()) { sectionError.value = '拒绝投稿时必须填写理由。'; return }
  upload.saving = true
  try {
    const response = await api.post({
      url: '/api/management/uploads/:id/', params: { id: upload.id },
      query: { action, expected_revision: upload.revision, target_path: upload.destination, reason: action === 'reject' ? upload.reason : undefined },
    })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) { sectionError.value = errorMessage(response.errors, '审核投稿失败。'); return }
    if (action === 'approve') message.success('审核已通过，资料正在发布。')
    if (tab.value === 'uploads' && uploads.value.includes(upload)) {
      uploads.value = uploads.value.filter(row => row !== upload)
      await Promise.allSettled([loadUploads(uploadPage.value), refreshPendingIndicators(['uploads'])])
    } else {
      await refreshPendingIndicators(['uploads'])
    }
  } catch {
    sectionError.value = '无法确认审核结果，请刷新列表后再试。'
  } finally {
    upload.saving = false
  }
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
const reasonLabel = (value: ManagementReport['reason']) => ({ spam: '垃圾广告', abuse: '攻击辱骂', privacy: '泄露隐私', other: '其他' })[value]
const uploadStatusLabel = (value: ResourceUploadRequest['status']) => ({ pending: '待审核', publishing: '发布中', approved: '已通过', rejected: '已拒绝', publish_failed: '发布失败' })[value]
const formatDate = (value: string) => new Date(value).toLocaleString('zh-CN')

const retrySection = () => {
  if (sectionLoading.value) return
  if (tab.value === 'reports') void loadReports(reportRetryPage)
  if (tab.value === 'uploads') void loadUploads(uploadRetryPage)
  if (tab.value === 'announcements') void loadAnnouncements(announcementRetryPage)
  if (tab.value === 'notifications') void loadTelegramSettings()
}

watch(tab, value => {
  if (value !== 'reports') reportRequestVersion += 1
  if (value !== 'uploads') uploadRequestVersion += 1
  if (value !== 'about') {
    aboutRequestVersion += 1
    aboutLoading.value = false
  }
  if (value !== 'announcements') announcementRequestVersion += 1
  if (!session.value?.elevated) return
  if (value === 'about') void loadAbout()
  if (value === 'reports') void loadReports()
  if (value === 'announcements') void loadAnnouncements()
  if (value === 'uploads') void loadUploads()
  if (value === 'notifications') void loadTelegramSettings()
})
watch([() => route.params.section, () => route.query.tab], () => { void syncTabFromRoute() })
watch(() => session.value?.elevated, elevated => { if (elevated && tab.value === 'about') void loadAbout(); if (elevated && tab.value === 'reports') void loadReports(); if (elevated && tab.value === 'announcements') void loadAnnouncements(); if (elevated && tab.value === 'uploads') void loadUploads(); if (elevated && tab.value === 'notifications') void loadTelegramSettings() })
watch(session, () => {
  pendingRequestVersions.reports += 1; pendingRequestVersions.uploads += 1
  hasPendingReports.value = false; hasPendingUploads.value = false
  void refreshPendingIndicators()
})
onMounted(loadSession)
onUnmounted(() => { reportRequestVersion += 1; uploadRequestVersion += 1; pendingRequestVersions.reports += 1; pendingRequestVersions.uploads += 1 })
</script>
