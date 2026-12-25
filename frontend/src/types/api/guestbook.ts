import { z } from 'zod'

import type { ErrorFactory } from './errors'
import { MethodMap } from './base'

export type GuestbookAuthor = {
  id: number | null
  nickname: string
  avatar: string | null
  uuid?: string | null
  has_avatar?: boolean
}

export type GuestbookEntry = {
  id: number
  root_id: number | null
  parent_id: number | null
  title?: string
  content: string
  anonymous: boolean
  can_reply_anonymously?: boolean
  is_deleted: boolean
  created_at: string
  updated_at: string
  priority: number
  is_visible: boolean
  like_count: number
  reply_count?: number
  children_count: number
  author: GuestbookAuthor
  is_me: boolean
  liked_by_me: boolean
}

export type DiscussionBoard = 'guestbook' | 'announcements'

const pageQuery = z.object({ page: z.number().optional(), pageSize: z.number().optional() })
const contentQuery = z.object({ content: z.string(), anonymous: z.boolean().optional(), submission_id: z.guid() })
const replyQuery = z.object({ content: z.string(), submission_id: z.guid() })

type PaginatedEntries = { page: number; max_page: number; count: number; results: GuestbookEntry[] }

export type APIGuestbookList = {
  endpoint: '/api/guestbook/'
  method: MethodMap.GET
  query: z.infer<typeof pageQuery>
  response: PaginatedEntries
}
export type APICreateGuestbook = {
  endpoint: '/api/guestbook/'
  method: MethodMap.POST
  query: z.infer<typeof contentQuery>
  response: { entry: GuestbookEntry }
  errors: ErrorFactory<'login' | 'content'>[]
}
export type APIGuestbookDetail = {
  endpoint: '/api/guestbook/:id/'
  method: MethodMap.GET
  params: { id: number }
  response: { entry: GuestbookEntry }
}
export type APIDeleteGuestbook = {
  endpoint: '/api/guestbook/:id/'
  method: MethodMap.DELETE
  params: { id: number }
  response: { entry_id: number }
}
export type APIGuestbookReplies = {
  endpoint: '/api/guestbook/:id/replies/'
  method: MethodMap.GET
  params: { id: number }
  query: z.infer<typeof pageQuery>
  response: PaginatedEntries
}
export type APICreateAnonymousGuestbookReply = Omit<APICreateGuestbookReply, 'endpoint'> & {
  endpoint: '/api/guestbook/:id/anonymous-replies/'
}

export type APICreateGuestbookReply = {
  endpoint: '/api/guestbook/:id/replies/'
  method: MethodMap.POST
  params: { id: number }
  query: z.infer<typeof contentQuery>
  response: { entry: GuestbookEntry }
  errors: ErrorFactory<'login' | 'content' | 'anonymous' | 'entry' | 'submission_id'>[]
}
export type APISetGuestbookLike = {
  endpoint: '/api/guestbook/:id/like/'
  method: MethodMap.PUT
  params: { id: number }
  query: { liked: boolean }
  response: { liked: boolean; like_count: number }
}
export type APIReportGuestbook = {
  endpoint: '/api/guestbook/:id/reports/'
  method: MethodMap.POST
  params: { id: number }
  query: { reason: 'spam' | 'abuse' | 'privacy' | 'other'; detail?: string }
  response: { report_id: number; created: boolean }
}
export type APIGuestbookContext = {
  endpoint: '/api/guestbook/:id/context/'
  method: MethodMap.GET
  params: { id: number }
  response: { root_id: number; path: number[]; entries: GuestbookEntry[] }
}

export type APIAnnouncementList = Omit<APIGuestbookList, 'endpoint'> & { endpoint: '/api/announcements/' }
export type APICreateAnnouncement = Omit<APICreateGuestbook, 'endpoint' | 'query'> & {
  endpoint: '/api/announcements/'
  query: APICreateGuestbook['query'] & { title: string }
}
export type APIAnnouncementDetail = Omit<APIGuestbookDetail, 'endpoint'> & { endpoint: '/api/announcements/:id/' }
export type APIDeleteAnnouncement = Omit<APIDeleteGuestbook, 'endpoint'> & { endpoint: '/api/announcements/:id/' }
export type APIAnnouncementReplies = Omit<APIGuestbookReplies, 'endpoint'> & { endpoint: '/api/announcements/:id/replies/' }
export type APICreateAnnouncementReply = Omit<APICreateGuestbookReply, 'endpoint' | 'query'> & {
  endpoint: '/api/announcements/:id/replies/'
  query: z.infer<typeof replyQuery>
}
export type APISetAnnouncementLike = Omit<APISetGuestbookLike, 'endpoint'> & { endpoint: '/api/announcements/:id/like/' }
export type APIReportAnnouncement = Omit<APIReportGuestbook, 'endpoint'> & { endpoint: '/api/announcements/:id/reports/' }
export type APIAnnouncementContext = Omit<APIGuestbookContext, 'endpoint'> & { endpoint: '/api/announcements/:id/context/' }
