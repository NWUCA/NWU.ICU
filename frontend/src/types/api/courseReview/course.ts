import { z } from 'zod'
import type { ErrorFactory } from '../errors'
import { MethodMap } from '../base'

// POST
// 推荐/不推荐课程
const APILikeNDislikeCourseQuery = z.object({
  course_id: z.number(),
  like: z.enum(['-1', '1']),
  selected: z.boolean(),
})
export type APILikeNDislikeCourse = {
  endpoint: '/api/assessment/course/like/'
  method: MethodMap.POST
  query: z.infer<typeof APILikeNDislikeCourseQuery>
  response: {
    name: string
    id: number
    user_option: number
    like: {
      like: number
      dislike: number
    }
  }
  errors: ErrorFactory<'course'>[]
}

// GET
// 课程列表
export const APICourseListQuery = z.object({
  order_by: z.enum(['rating', 'popular']),
  course_type: z.enum([
    'all',
    'general',
    'pe',
    'english',
    'professional',
    'politics',
    'required',
    'optional',
  ]),
  page: z.number(),
  pageSize: z.number().int().min(1).max(100).optional(),
})
export type APICourseList = {
  endpoint: '/api/assessment/courselist/'
  method: MethodMap.GET
  query: z.infer<typeof APICourseListQuery>
  response: {
    count: number
    max_page: number
    page: number
    results: {
      id: number
      name: string
      classification: string
      teacher: string
      semester: string
      review_count: number
      average_rating: number
      normalized_rating: number
    }[]
  }
}

// GET
// 学院列表
export type APISchoolList = {
  endpoint: '/api/assessment/school/',
  method: MethodMap.GET,
  response: {
    schools: {
      id: number,
      name: string
    }[]
  }
}

// GET
// 课程信息(评论信息, 评分等)
const APICourseInfoParams = z.object({
  id: z.number(),
})
export type APICourseInfo = {
  endpoint: `/api/assessment/course/${string}/`
  method: MethodMap.GET
  params: z.infer<typeof APICourseInfoParams>
  query: {
    page?: number
    pageSize?: number
    sort?: 'liked' | 'newest' | 'oldest' | 'highest' | 'lowest'
    semester?: number
    rating?: number
    focus_review_id?: number
    focus_reply_id?: number
  }
  response: {
    id: number
    code: string
    name: string
    category: string
    teachers: {
      id: number
      avatar_uuid: string | null
      name: string
      school: string
      course: {
        id: number
        name: string
      }[]
    }[]
    semester: string[]
    school: string
    like: {
      like: number
      dislike: number
      user_option: number
    }
    rating_avg: string
    normalized_rating_avg: string
    request_user_review_id: number | null
    request_user_review: {
      id: number
      version: string
      content: string
      rating: number
      anonymous: boolean
      difficulty: number
      grade: number
      homework: number
      reward: number
      semester: number
    } | null
    total_review_count: number
    reviews: {
      page: number
      max_page: number
      count: number
      facets: {
        selected_semester_name: string | null
        semesters: { semester_id: number; semester__name: string; count: number }[]
        ratings: { rating: number; count: number }[]
      }
      results: {
        id: number
        is_deleted: boolean
        content: string
        rating: number
        modified_time: string
        created_time: string
        edited: boolean
        like: {
          like: number
          dislike: number
          user_option: number
        }
        difficulty: number
        grade: number
        homework: number
        reward: number
        semester: string
        author: {
          id: number
          nickname: string
          avatar: string
          uuid?: string
          has_avatar?: boolean
          anonymous: boolean
          is_student: boolean
        }
        reply_count: number
        focus_reply_id?: number
        reply_next_cursor: number | null
        reply: {
          id: number
          content: string
          floor_number: number
          created_time: string
          parent: number
          created_by: {
            id: number
            name: string
            avatar: string
            uuid?: string
            has_avatar?: boolean
          }
          like: {
            like: number
            dislike: number
            user_option: number
          }
          is_deleted: boolean
        }[]
      }[]
    }
    other_dup_name_course: {
      course_id: number
      teacher_name: string
      school: string
      rating: number
      normalized_rating: number
    }[]
  }
}

// POST
// 新增课程
export const APICourseNewQuery = z.object({
  name: z.string(),
  school: z.number(),
  classification: z.enum([
    'general',
    'pe',
    'english',
    'professional',
    'politics',
    'required',
    'optional',
  ]),
  teacher_ids: z.array(z.number().int().positive()).min(1),
})
export type APICourseNew = {
  endpoint: '/api/assessment/course/'
  method: MethodMap.POST
  query: z.infer<typeof APICourseNewQuery>
  response: {
    course_id: number
  }
  errors: ErrorFactory<'course' | 'classification' | 'school' | 'teacher' | 'teacher_ids'>[]
}

export type CourseMatch = {
  id: number
  name: string
  classification: string
  teachers: { id: number; name: string }[]
}
export type APICourseMatches = {
  endpoint: '/api/assessment/course/matches/'
  method: MethodMap.GET
  query: { school: number; name: string }
  response: { results: CourseMatch[] }
}

export type APICourseClassificationRequest = {
  endpoint: `/api/assessment/course/${number}/classification-request/`
  method: MethodMap.POST
  params: { id: number }
  query: {
    classification: APICourseNew['query']['classification']
    expected_classification: string
    school: number
    name: string
    teacher_ids: number[]
  }
  response: unknown
  errors: ErrorFactory<string>[]
}

// GET
// 获取学期列表
export type APISemesterList = {
  endpoint: '/api/assessment/semester/'
  method: MethodMap.GET
  response: Record<string, string>
}
