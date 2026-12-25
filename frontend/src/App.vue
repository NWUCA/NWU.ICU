<template>
  <ShadcnFeedbackProvider>
    <div class="flex min-h-screen flex-col">
      <NavBar v-if="!isManagement" :key="identityRevision" />
      <div class="flex flex-1 flex-col bg-zinc-50 text-zinc-950" :class="isManagement ? 'management-shell' : 'home-shell'">
        <div class="flex-1">
          <RouterView v-if="!needsIdentity || identityReady" :key="pageKey" />
          <LoadError v-else-if="profileError" :message="profileError" @retry="fetchUserInfo()" />
          <LoadingSkeleton v-else label="正在确认登录状态" />
        </div>
        <footer v-if="!isManagement && !isMessagePage" class="flex flex-wrap items-center justify-center gap-x-2 gap-y-1 px-4 py-5 text-center text-xs text-zinc-500">
          <span>{{ siteConfig.footer_start_year ? `${siteConfig.footer_start_year}-` : '' }}{{ new Date().getFullYear() }} {{ siteConfig.site_name }}</span>
          <template v-for="{ label, url, commit } in versions" :key="label">
            <span aria-hidden="true">·</span>
            <a v-if="url" :href="url" :title="commit" target="_blank" rel="noopener noreferrer" class="hover:text-gray-700 hover:underline">{{ label }} {{ shortCommit(commit) }}</a>
            <span v-else :title="commit">{{ label }} {{ shortCommit(commit) }}</span>
          </template>
        </footer>
      </div>
    </div>
    <CaptchaChallenge :key="`captcha-${identityRevision}`" />
  </ShadcnFeedbackProvider>
</template>

<script lang="ts" setup>
import { siteConfig } from '@/lib/siteConfig'
import { computed, onBeforeUnmount, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useUnreadBadge, useUser } from '@/lib/useUser'
import { identityReady, identityRevision, signedOutRevision } from '@/lib/requestIdentity'
import LoadError from '@/components/common/LoadError.vue'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import ShadcnFeedbackProvider from '@/components/common/ShadcnFeedbackProvider.vue'
import NavBar from '@/components/NavBar.vue'
import CaptchaChallenge from '@/components/common/CaptchaChallenge.vue'

const route = useRoute()
const { profileError, fetchUserInfo } = useUser()
const isMessagePage = computed(() => /^\/message(?:\/|$)/.test(route.path))
useUnreadBadge(() => isMessagePage.value)
const isManagement = computed(() => Boolean(route.meta.isManagement))
// Course details and profile activity may reveal the owner's anonymous posts.
// Wait for the same identity that will own their editor and drafts.
const needsIdentity = computed(() => isManagement.value ||
  ['resourceUpload', 'bindCollegeMail', 'courseReviewItem', 'userProfile',
    'guestbook', 'guestbookDetail', 'announcements', 'announcementDetail'].includes(String(route.name)))
// Keep public downloads running. Upload handles the explicit guest-login
// handoff itself, but must always remount when leaving a signed-in account.
// Password recovery clears editable fields itself on account changes, so the
// non-sensitive success screen survives the reset invalidating this session.
const pageKey = computed(() => route.name === 'disk' || route.name === 'forgetPassword' ? route.name
  : route.name === 'resourceUpload' ? signedOutRevision.value : identityRevision.value)
const previousTheme = document.documentElement.getAttribute('data-ui-theme')
watch(isManagement, (management) => {
  document.documentElement.setAttribute('data-ui-theme', management ? 'management' : 'shadcn')
}, { immediate: true, flush: 'sync' })
onBeforeUnmount(() => {
  if (previousTheme === null) document.documentElement.removeAttribute('data-ui-theme')
  else document.documentElement.setAttribute('data-ui-theme', previousTheme)
})
const frontendCommit = import.meta.env.VITE_FRONTEND_COMMIT
const backendCommit = import.meta.env.VITE_BACKEND_COMMIT
const commitUrl = (repositoryUrl: string, commit: string) => {
  if (!/^[a-f\d]{7,40}$/i.test(commit)) return ''
  try {
    const url = new URL(repositoryUrl)
    if (url.protocol !== 'https:') return ''
    return `${url.href.replace(/\/$/, '').replace(/\.git$/, '')}/commit/${commit}`
  } catch {
    return ''
  }
}
const versions = computed(() => {
  const frontend = { label: '前端', url: commitUrl(siteConfig.frontend_repository_url, frontendCommit), commit: frontendCommit }
  const backend = { label: '后端', url: commitUrl(siteConfig.backend_repository_url, backendCommit), commit: backendCommit }
  if (frontendCommit === backendCommit && frontend.url === backend.url) {
    return [{ ...frontend, label: '版本' }]
  }
  return [frontend, backend]
})
const shortCommit = (commit: string) => commit === 'unknown' ? 'unknown' : commit.slice(0, 8)
</script>

<style scoped>
.home-shell footer a:hover {
  color: #18181b;
}
</style>
