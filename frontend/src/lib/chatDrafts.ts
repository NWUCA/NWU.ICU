import { reactive, type InjectionKey } from 'vue'

// Keep private drafts inside this inbox, including while a mobile chat is
// closed. Leaving the inbox or changing accounts discards the entire map.
export const createChatDrafts = () => reactive({
  entries: new Map<number, { content: string; submissionId?: string }>(),
  sending: new Set<number>(),
})
export const chatDraftsKey: InjectionKey<ReturnType<typeof createChatDrafts>> = Symbol('chatDrafts')
