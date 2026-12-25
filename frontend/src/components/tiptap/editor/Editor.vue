<template>
  <div ref="editorContainer" class="flex min-h-full flex-col">
    <editor-toolbar :editor="editor" v-if="editor && showToolbar" />
    <div class="editor-input-area max-w-none flex flex-1 cursor-text p-4" @mousedown="focusEditorFromBlankArea">
      <editor-content
        :editor="editor"
        class="editor-content prose prose-sm sm:prose-base lg:prose-lg xl:prose-xl flex-1"
      />
    </div>
  </div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, watch } from 'vue'
import type { Editor } from '@tiptap/core'
import { useEditor, EditorContent } from '@tiptap/vue-3'
import StarterKit from '@tiptap/starter-kit'
import { Placeholder } from '@tiptap/extensions'
import Image from '@tiptap/extension-image'
import FileHandler from '@tiptap/extension-file-handler'
import { useFileUpload } from '@/lib/fileUploads'
import { useShadcnToast } from '@/lib/useShadcnToast'
import EditorToolbar from './EditorToolbar.vue'
import { prepareEditorImage } from './editorImage'
import 'prosemirror-view/style/prosemirror.css'
import TextAlign from '@tiptap/extension-text-align'
import { TableKit } from '@tiptap/extension-table'
import { sanitizeUserRichText } from '@/lib/richText'

const {
  placeholder = '点击此处，在这里输入新内容...',
  showToolbar = true,
  defaultContent = '',
} = defineProps<{
  placeholder?: string
  showToolbar?: boolean
  defaultContent?: string
}>()

const emit = defineEmits<{
  (e: 'update:modelValue', value: string): void
}>()

const content = defineModel<string>()
if (defaultContent) {
  content.value = defaultContent
}
const message = useShadcnToast()
let mounted = true
let lastEmitted: string | undefined
onBeforeUnmount(() => { mounted = false })

const editor = useEditor({
  extensions: [
    StarterKit.configure({
      trailingNode: false,
      link: {
        openOnClick: false,
        HTMLAttributes: {
          class: 'text-zinc-950 underline underline-offset-4 hover:text-zinc-700',
        },
        defaultProtocol: 'https',
      },
    }),
    // TODO: Mathematics
    // TODO: CodeBlockLowlight
    Placeholder.configure({
      placeholder,
    }),
    FileHandler.configure({
      onPaste: async (currentEditor, files, htmlContent) => {
        if (htmlContent) {
          return
        }
        for (const file of files) {
          if (!mounted || currentEditor.isDestroyed) return
          await handleFile(
            currentEditor,
            file,
            currentEditor.state.selection.anchor
          )
        }
      },
      onDrop: async (currentEditor, files, pos) => {
        // Decode and upload one at a time, even for a multi-file drop.
        for (const file of files) {
          if (!mounted || currentEditor.isDestroyed) return
          if (await handleFile(currentEditor, file, pos)) pos = currentEditor.state.selection.anchor
        }
      },
    }),
    Image,
    TextAlign.configure({
      types: ['heading', 'paragraph'],
    }),
    TableKit.configure({ table: { resizable: true } }),
  ],
  editorProps: {
    // Keep pasted images in the document consistent with the saved HTML.
    transformPastedHTML: sanitizeUserRichText,
    attributes: {
      class:
        'prose prose-sm sm:prose-base lg:prose-lg xl:prose-2xl m-5 focus:outline-none',
    },
  },
  autofocus: true,
  injectCSS: true,
  content: sanitizeUserRichText(content.value || ''),
  onUpdate: ({ editor }) => {
    lastEmitted = sanitizeUserRichText(editor.getHTML())
    emit('update:modelValue', lastEmitted)
  },
})

watch(
  () => content.value,
  (newContent) => {
    // Replacing our own sanitized output resets ProseMirror's selection
    // when link attributes differ from the editor's serialization.
    const echoed = lastEmitted === newContent
    lastEmitted = undefined
    if (echoed) return
    if (
      editor.value &&
      newContent !== editor.value.getHTML() &&
      newContent !== undefined
    ) {
      editor.value.commands.setContent(sanitizeUserRichText(newContent), { emitUpdate: false })
    }
  }
)

const handleFile = async (currentEditor: Editor, file: File, pos: number) => {
  const prepared = await prepareEditorImage(file)
  if (!mounted || currentEditor.isDestroyed) return
  if ('error' in prepared) {
    message.error(prepared.error)
    return
  }
  const { uploadFile, succeed, imageUrl, errors } = useFileUpload('img')

  await uploadFile(prepared.file)

  if (!mounted || currentEditor.isDestroyed) return
  if (succeed.value && imageUrl.value) {
    return currentEditor
      .chain()
      .insertContentAt(pos, {
        type: 'image',
        attrs: {
          src: imageUrl.value,
        },
      })
      .run()
  } else {
    message.error(`上传文件失败: ${errors.value.join(', ') || '请稍后重试'}`)
  }
}

const focusEditorFromBlankArea = (event: MouseEvent) => {
  const target = event.target as HTMLElement
  if (target.closest('.ProseMirror')) return

  event.preventDefault()
  editor.value?.commands.focus('end')
}
</script>

<style>
/* Share the text baseline with the empty paragraph's caret. Absolute positioning
   and floats create a separate line box, whose font fallback metrics can differ. */
.tiptap p.is-editor-empty:first-child::before {
  color: var(--ui-text-muted);
  content: attr(data-placeholder);
  display: inline-block;
  font: inherit;
  letter-spacing: inherit;
  line-height: inherit;
  overflow: visible;
  pointer-events: none;
  vertical-align: baseline;
  white-space: nowrap;
  width: 0;
}

.editor-content > .ProseMirror {
  min-height: 100%;
}

/* Table styles */
.ProseMirror table {
  border-collapse: collapse;
  margin: 0;
  overflow: hidden;
  table-layout: fixed;
  width: 100%;
}

.ProseMirror td,
.ProseMirror th {
  border: var(--ui-table-border-width) solid var(--ui-border-strong);
  box-sizing: border-box;
  min-width: 1em;
  padding: 8px;
  position: relative;
  vertical-align: top;
}

.ProseMirror th {
  background-color: var(--ui-background);
  font-weight: var(--ui-table-heading-weight);
  text-align: left;
}

.ProseMirror .selectedCell:after {
  background: var(--ui-table-selection);
  content: '';
  left: 0;
  right: 0;
  top: 0;
  bottom: 0;
  pointer-events: none;
  position: absolute;
  z-index: 2;
}

.ProseMirror .column-resize-handle {
  background-color: var(--ui-table-resize-handle);
  bottom: -2px;
  position: absolute;
  right: -2px;
  pointer-events: none;
  top: 0;
  width: 4px;
}

.tableWrapper {
  padding: 1rem 0;
  overflow-x: auto;
}

.resize-cursor {
  cursor: ew-resize;
  cursor: col-resize;
}
</style>
