<template>
  <div class="relative">
    <div class="flow-root" :class="{ 'max-h-60 overflow-hidden': !expanded && needExpand }">
      <div ref="container" class="max-w-none viewer">
        <div ref="content" class="tiptap prose prose-sm sm:prose-base lg:prose-lg xl:prose-2xl m-5"
          @click="handleLink" @auxclick="handleLink" />
      </div>
    </div>
    <div
      v-if="!expanded && isContentOverflowing && needExpand"
      :class="[
        `${expandColor}`,
        'pointer-events-none absolute bottom-0 left-0 right-0 flex h-24 items-end justify-center bg-gradient-to-t from-20% to-transparent pb-1',
      ]"
    >
      <ExpandButton
        class="pointer-events-auto"
        :expandButtonText="expandButtonText"
        :expanded="expanded"
        @toggle="handleToggleExpand"
      />
    </div>
    <div
      v-if="expanded && isContentOverflowing && needExpand"
      class="flex w-full justify-center mt-3 mb-2"
    >
      <ExpandButton
        :expandButtonText="expandButtonText"
        :expanded="expanded"
        @toggle="handleToggleExpand"
      />
    </div>
    <LinkConfirmModal
      v-if="showModal"
      :show="showModal"
      :url="currentUrl"
      :label="currentLabel"
      @confirm="handleConfirm"
      @cancel="handleCancel"
    />
  </div>
</template>

<script setup lang="ts">
import { ref, watchPostEffect } from 'vue'
import ExpandButton from './ExpandButton.vue'
import LinkConfirmModal from './LinkConfirmModal.vue'
import { openSafeExternalUrl, toSafeExternalUrl } from '@/lib/security'
import { readOnlyRichText } from '@/lib/richText'
import '../richText.css'

const {
  value = '',
  needExpand = true,
  expandColor = 'from-gray-100',
  expandButtonText,
  emitToggle,
} = defineProps<{
  expandColor?: string
  value: string
  needExpand?: boolean
  expandButtonText?: string
  emitToggle?: boolean
}>()

const emit = defineEmits<{
  (e: 'toggle'): void
}>()

const container = ref<HTMLElement>()
const content = ref<HTMLElement>()
const expanded = ref(false)
const isContentOverflowing = ref(false)
const showModal = ref(false)
const currentUrl = ref('')
const currentLabel = ref('')

watchPostEffect(() => {
  content.value?.replaceChildren(readOnlyRichText(value))
  expanded.value = false
  showModal.value = false
})

watchPostEffect((onCleanup) => {
  const element = container.value
  if (!element || !needExpand) return
  // The initial observation also covers late image loads and width changes.
  const observer = new ResizeObserver(() => {
    isContentOverflowing.value = element.scrollHeight > 240
  })
  observer.observe(element)
  onCleanup(() => observer.disconnect())
})

const handleToggleExpand = () => {
  if (emitToggle) {
    emit('toggle')
  } else {
    expanded.value = !expanded.value
  }
}

const handleLink = (event: MouseEvent) => {
  if (!(event.target instanceof Element) || event.button > 1) return
  const link = event.target.closest('a')
  if (!link) return
  event.preventDefault()
  const url = toSafeExternalUrl(link.getAttribute('href'))
  if (!url) return
  currentUrl.value = url
  currentLabel.value = link.textContent?.trim() ?? ''
  showModal.value = true
}

const handleConfirm = () => {
  openSafeExternalUrl(currentUrl.value)
  showModal.value = false
}

const handleCancel = () => {
  showModal.value = false
}
</script>

<style>
.viewer .tiptap { white-space: pre-wrap; overflow-wrap: anywhere; }
.viewer .tiptap p:empty::after { content: '\00a0'; }
.viewer .tiptap a { color: var(--ui-link); text-decoration: underline; text-underline-offset: 0.25rem; }
.viewer .tiptap pre { white-space: pre; overflow-x: auto; }
</style>
