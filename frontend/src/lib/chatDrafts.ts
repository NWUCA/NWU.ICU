import { shallowReactive, type InjectionKey } from 'vue'
import type { APIUserMessageList } from '@/types/api/messages/inbox'

type Draft = Readonly<{
  content: string
  // New contacts have no server-side inbox row until the first successful send.
  contact?: APIUserMessageList['response']['results'][number]['chatter']
}>
type OutgoingMessage = Draft & Readonly<{
  submissionId: string
  status: 'sending' | 'failed'
}>

// One message center per account. Keep the next sentence independent of the
// exact payload and submission ID that may still need to be retried.
export const createChatDrafts = () => {
  const entries = shallowReactive(new Map<number, Draft>())
  const outgoing = shallowReactive(new Map<number, OutgoingMessage>())
  const clear = () => {
    entries.clear()
    outgoing.clear()
  }
  return { entries, outgoing, clear }
}
export const chatDraftsKey: InjectionKey<ReturnType<typeof createChatDrafts>> = Symbol('chatDrafts')
