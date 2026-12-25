import { z } from 'zod'
import type { ErrorFactory } from '../errors'
import { MethodMap } from '../base'
import type { ResourceSearchPage } from '@/lib/resourceBrowser'

export type APIResourceSearch = {
  endpoint: '/api/resources/search/'
  method: MethodMap.GET
  query: {
    q: string
    path: string
    page?: number
    clamp_page?: boolean
    sort?: 'name' | 'modified' | 'size'
    direction?: 'asc' | 'desc'
    type?: 'all' | 'file' | 'directory'
  }
  response: ResourceSearchPage
  errors: ErrorFactory<'keyword'>[]
}

// POST
// 搜索
export const APISearchQuery = z.object({
  keyword: z.string(),
  type: z.enum(['review', 'course', 'teacher', 'resource']),
  current_page: z.number().int().min(1).optional(),
  page_size: z.number().int().min(1).max(100).optional(),
})
export type ReviewSearchResult = {
  id: number
  course: {
    id: number
    name: string
  }
  content: string
  content_highlight_ranges?: [number, number][]
  rating: number
  created_by: {
    id: number
    nickname: string
    avatar_uuid: string
    uuid?: string
    has_avatar?: boolean
  }
  modify_time: string
  like: {
    like: number
    dislike: number
  }
  semester: string
}
export type CourseSearchResult = {
  id: number
  name: string
  course_code?: string | null
  name_highlight_ranges?: [number, number][]
  teacher: string
  classification: string
  school: string
  semester: string
  rating: {
    average_rating: number
    normalized_rating: number
  }
  like: {
    like: number
    dislike: number
  }
  review_count: number
  latest_review_time: string | null
}
export type TeacherSearchResult = {
  id: number
  name: string
  name_highlight_ranges?: [number, number][]
  school: string
  avatar_uuid?: string | null
}
export type ResourceSearchResult = {
  id?: number
  name: string
  size: number
  path: string
  type: string
  url: string
}
export type APISearch = {
  endpoint: '/api/search/'
  method: MethodMap.POST
  query: z.infer<typeof APISearchQuery>
  response: {
    search_result: {
      review: ReviewSearchResult
      course: CourseSearchResult
      teacher: TeacherSearchResult
      resource: ResourceSearchResult
    }[z.infer<typeof APISearchQuery>['type']][]
    // pagination
    total_pages: number
    current_page: number
    has_next: boolean
    has_previous: boolean
    total_count: number
  }
  errors: ErrorFactory<'keyword'>[]
}
