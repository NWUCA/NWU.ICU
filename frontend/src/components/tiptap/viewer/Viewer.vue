<!-- TODO: Remove tiptap dependency for viewer -->
<template>
  <div class="relative">
    <div class="flow-root" :class="{ 'max-h-60 overflow-hidden': !expanded && needExpand }">
      <div ref="editorContainer">
        <div class="max-w-none viewer">
          <editor-content :editor="editor" />
        </div>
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
      :show="showModal"
      :url="currentUrl"
      :label="currentLabel"
      @confirm="handleConfirm"
      @cancel="handleCancel"
    />
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted, nextTick, onUnmounted, watch } from 'vue'
import { useEditor, EditorContent } from '@tiptap/vue-3'
import StarterKit from '@tiptap/starter-kit'
import Image from '@tiptap/extension-image'
import ExpandButton from './ExpandButton.vue'
import 'prosemirror-view/style/prosemirror.css'
import TextAlign from '@tiptap/extension-text-align'
import { TableKit } from '@tiptap/extension-table'
import LinkConfirmModal from './LinkConfirmModal.vue'
import { openSafeExternalUrl, toSafeExternalUrl } from '@/lib/security'
import { sanitizeUserRichText } from '@/lib/richText'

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

const editor = useEditor({
  extensions: [
    StarterKit.configure({
      trailingNode: false,
      link: {
        openOnClick: false,
        defaultProtocol: 'https',
        autolink: false,
        HTMLAttributes: {
          class: 'text-zinc-950 underline underline-offset-4 hover:text-zinc-700',
        },
      },
    }),
    // TODO: Mathematics
    // TODO: CodeBlockLowlight
    Image,
    TextAlign.configure({
      types: ['heading', 'paragraph'],
    }),
    TableKit.configure({ table: { resizable: true } }),
  ],
  editorProps: {
    attributes: {
      class:
        'prose prose-sm sm:prose-base lg:prose-lg xl:prose-2xl m-5 focus:outline-none',
    },
    handleClick: (_view, _pos, event) => {
      const link = (event.target as HTMLElement).closest('a')
      if (link) {
        event.preventDefault()
        const href = link.getAttribute('href')
        const safeUrl = href ? toSafeExternalUrl(href) : null
        if (safeUrl) showLinkConfirm(safeUrl, link.textContent?.trim() ?? '')
        return true
      }
      return false
    },
  },
  injectCSS: true,
  editable: false,
  content: sanitizeUserRichText(value),
})

watch(
  () => value,
  (newValue) => {
    const safeContent = sanitizeUserRichText(newValue)
    if (editor.value && editor.value.getHTML() !== safeContent) {
      editor.value.commands.setContent(safeContent, { emitUpdate: false })
    }
  },
)

const editorContainer = ref<HTMLElement | null>()
let resizeObserver: ResizeObserver | null = null

onMounted(async () => {
  await nextTick()
  if (editorContainer.value) {
    checkContentOverflow(editorContainer.value.scrollHeight)

    // Create and start the ResizeObserver
    resizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        checkContentOverflow(entry.target.scrollHeight)
      }
    })
    resizeObserver.observe(editorContainer.value)
  }
})

onUnmounted(() => {
  if (resizeObserver) {
    resizeObserver.disconnect()
    resizeObserver = null
  }
})

const expanded = ref(false)
const isContentOverflowing = ref(false)

const checkContentOverflow = (contentHeight: number) => {
  if (needExpand) {
    isContentOverflowing.value = contentHeight > 240 // 60px * 4 lines
  } else {
    isContentOverflowing.value = false
  }
}

const handleToggleExpand = () => {
  if (emitToggle) {
    emit('toggle')
  } else {
    expanded.value = !expanded.value
  }
}

const showModal = ref(false)
const currentUrl = ref('')
const currentLabel = ref('')

const showLinkConfirm = (url: string, label: string) => {
  currentUrl.value = url
  currentLabel.value = label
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
.tiptap {
  blockquote {
    quotes: none;
    font-style: normal;
  }

  p {
    @apply text-base;
  }

  @apply ml-2;
}

/* TODO: Not sure if this is a good fix */
.tiptap * {
  margin-top: 0.5rem;
  margin-bottom: 0.5rem;
}
/*
.viewer > * > .ProseMirror-selectednode {
  outline: none !important;
} */
</style>
