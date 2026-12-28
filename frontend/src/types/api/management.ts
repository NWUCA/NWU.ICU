import type {
  AuthenticationResponseJSON,
  PublicKeyCredentialCreationOptionsJSON,
  PublicKeyCredentialRequestOptionsJSON,
  RegistrationResponseJSON,
} from '@simplewebauthn/browser'
import type { ErrorFactory } from './errors'
import { MethodMap } from './base'
import type { GuestbookEntry } from './guestbook'
import type { APIResourceDirectories, ResourceUploadRequest } from './resourceUpload'
import type { ResourceEntry } from '@/lib/resourceBrowser'

export type ManagedResourceFile = ResourceEntry & { version: string; modified_at: string }
export type ResourceTrashEntry = { id: string; path: string; name: string; size: number; deleted_at: string; deleted_by: number }
export type APIManagementResourceFiles = {
  endpoint: '/api/management/resources/'
  method: MethodMap.GET
  query: { path: string }
  response: { path: string; entries: ManagedResourceFile[]; max_file_size: number; max_files: number }
  errors: ManagementErrors
}
export type APIManagementResourceTrash = {
  endpoint: '/api/management/resources/trash/'
  method: MethodMap.GET
  response: { entries: ResourceTrashEntry[] }
  errors: ManagementErrors
}
export type APIManagementResourceUpload = {
  endpoint: '/api/management/resources/upload/'
  method: MethodMap.POST
  query: FormData
  response: { uploaded: number }
  errors: ManagementErrors
}
export type ResourceFileAction = { action: 'move' | 'delete' | 'rename'; path: string; version: string; destination?: string; name?: string } | { action: 'restore'; trash_id: string; name?: string }
export type APIManagementResourceAction = {
  endpoint: '/api/management/resources/action/'
  method: MethodMap.POST
  query: ResourceFileAction
  response: { action: string }
  errors: ManagementErrors
}

export type APIManagementUploadBlacklist = {
  endpoint: '/api/management/uploads/blacklist/'
  method: MethodMap.GET
  response: { paths: string[] }
  errors: ManagementErrors
}

export type APIManagementUploadBlacklistUpdate = {
  endpoint: '/api/management/uploads/blacklist/'
  method: MethodMap.POST
  query: { action: 'add' | 'remove'; path: string }
  response: { paths: string[] }
  errors: ManagementErrors
}

export type APIManagementUploadDirectories = {
  endpoint: '/api/management/uploads/directories/'
  method: MethodMap.GET
  query: { path: string }
  response: APIResourceDirectories['response']
  errors: ManagementErrors
}

export type ManagementPermissions = {
  moderate_reports: boolean
  publish_announcements: boolean
  review_resource_uploads: boolean
  manage_resource_files?: boolean
  manage_telegram_notifications: boolean
  view_monitoring?: boolean
}

export type TelegramNotificationSettings = {
  user_registration_enabled: boolean
  guestbook_entry_enabled: boolean
  course_review_enabled: boolean
  reply_enabled: boolean
}

export type ManagementSession = {
  passkey_enrolled: boolean
  passkey_count: number
  elevated: boolean
  elevated_until: number | null
  permissions: ManagementPermissions
}

export type ManagementReport = {
  id: number
  reason: 'spam' | 'abuse' | 'privacy' | 'other'
  detail: string
  status: 'pending' | 'dismissed' | 'removed'
  handling_note: string
  created_at: string
  handled_at: string | null
  reporter: { id: number; username: string; nickname: string }
  entry: {
    id: number
    board: 'guestbook' | 'announcement'
    title: string
    content: string
    is_deleted: boolean
    parent_id: number | null
    root_id: number | null
    author: { id: number; username: string; nickname: string }
    parent_content: string
  }
}

type Page<T> = { page: number; max_page: number; count: number; results: T[] }
type ManagementErrors = ErrorFactory<'auth' | 'passkey'>[]

export type APIManagementSession = {
  endpoint: '/api/management/session/'
  method: MethodMap.GET
  response: ManagementSession
  errors: ManagementErrors
}

type PerformanceMetric = { samples: number; p75_ms: number | null }

export type MonitoringReport = {
  today_errors: number
  errors: Array<{
    release: string
    page: string
    browser: string
    error_type: string
    context?: import('./monitorEvents').ErrorContext | null
    chunk: string
    line: number
    col: number
    count: number
    last_at: string
  }>
  releases: Array<{
    release: string
    errors: number
    load: PerformanceMetric
    route: PerformanceMetric
    directory: PerformanceMetric
    last_at: string
  }>
}

export type APIManagementMonitoring = {
  endpoint: '/api/management/monitoring/'
  method: MethodMap.GET
  response: MonitoringReport
  errors: ManagementErrors
}

export type NotificationChannel = {
  id: string
  label: string
  target: string
  unavailable: string | null
}

export type APIManagementNotificationChannels = {
  endpoint: '/api/management/notifications/channels/'
  method: MethodMap.GET
  response: { channels: NotificationChannel[] }
  errors: ManagementErrors
}

export type APIManagementNotificationTest = {
  endpoint: '/api/management/notifications/test/'
  method: MethodMap.POST
  query: { channel: string }
  response: { channel: string }
  errors: ErrorFactory<'auth' | 'channel' | 'throttle'>[]
}

export type APIManagementTelegramNotificationSettings = {
  endpoint: '/api/management/notifications/telegram/'
  method: MethodMap.GET
  response: TelegramNotificationSettings
  errors: ManagementErrors
}

export type APIManagementTelegramNotificationSettingsUpdate = {
  endpoint: '/api/management/notifications/telegram/'
  method: MethodMap.POST
  query: TelegramNotificationSettings
  response: TelegramNotificationSettings
  errors: ManagementErrors
}

export type APIManagementPasskeyAuthenticationOptions = {
  endpoint: '/api/management/passkeys/authentication/options/'
  method: MethodMap.POST
  response: PublicKeyCredentialRequestOptionsJSON
  errors: ManagementErrors
}

export type APIManagementPasskeyAuthenticationVerify = {
  endpoint: '/api/management/passkeys/authentication/verify/'
  method: MethodMap.POST
  query: { credential: AuthenticationResponseJSON }
  response: { elevated_until: string }
  errors: ManagementErrors
}

export type APIManagementPasskeyRegistrationOptions = {
  endpoint: '/api/management/passkeys/registration/options/'
  method: MethodMap.POST
  query: { enrollment_code: string; name: string }
  response: PublicKeyCredentialCreationOptionsJSON
  errors: ManagementErrors
}

export type APIManagementPasskeyRegistrationVerify = {
  endpoint: '/api/management/passkeys/registration/verify/'
  method: MethodMap.POST
  query: { credential: RegistrationResponseJSON }
  response: { credential: { id: number; name: string }; elevated_until: string }
  errors: ManagementErrors
}

export type APIManagementReportList = {
  endpoint: '/api/management/reports/'
  method: MethodMap.GET
  query: { status?: 'pending' | 'dismissed' | 'removed'; board?: 'guestbook' | 'announcement'; page?: number; pageSize?: number }
  response: Page<ManagementReport>
  errors: ManagementErrors
}

export type APIManagementReportResolve = {
  endpoint: '/api/management/reports/:id/resolve/'
  method: MethodMap.POST
  params: { id: number }
  query: { decision: 'dismiss' | 'remove'; note: string }
  response: { report_ids: number[] }
  errors: ManagementErrors
}

export type APIManagementAnnouncementCreate = {
  endpoint: '/api/management/announcements/'
  method: MethodMap.POST
  query: { title: string; content: string; priority: number; submission_id: string }
  response: { entry: GuestbookEntry; created: boolean }
  errors: ManagementErrors
}

export type APIManagementAnnouncementList = {
  endpoint: '/api/management/announcements/'
  method: MethodMap.GET
  query: { visibility?: 'published' | 'hidden'; id?: number; page?: number; pageSize?: number }
  response: Page<GuestbookEntry>
  errors: ManagementErrors
}

export type APIManagementAnnouncementUpdate = {
  endpoint: '/api/management/announcements/:id/'
  method: MethodMap.PUT
  params: { id: number }
  query: { title: string; content: string; priority: number; expected_updated_at: string }
  response: { entry: GuestbookEntry }
  errors: ManagementErrors
}

export type APIManagementAnnouncementVisibility = {
  endpoint: '/api/management/announcements/:id/visibility/'
  method: MethodMap.POST
  params: { id: number }
  query: { visible: boolean; expected_updated_at: string }
  response: { entry: GuestbookEntry }
  errors: ManagementErrors
}

export type APIManagementAnnouncementDelete = {
  endpoint: '/api/management/announcements/:id/'
  method: MethodMap.DELETE
  params: { id: number }
  query: { expected_updated_at: string }
  response: { entry_id: number }
  errors: ManagementErrors
}

export type ManagementAbout = { title: string; content: string; update_time: string | null }

export type APIManagementAbout = {
  endpoint: '/api/management/about/'
  method: MethodMap.GET
  response: { about: ManagementAbout }
  errors: ManagementErrors
}

export type APIManagementAboutUpdate = {
  endpoint: '/api/management/about/'
  method: MethodMap.PUT
  query: { content: string; expected_update_time: string | null }
  response: { about: ManagementAbout }
  errors: ManagementErrors
}

export type APIManagementUploadList = {
  endpoint: '/api/management/uploads/'
  method: MethodMap.GET
  query: { status?: ResourceUploadRequest['status']; page?: number; pageSize?: number }
  response: Page<ResourceUploadRequest>
  errors: ManagementErrors
}

export type APIManagementUploadDetail = {
  endpoint: '/api/management/uploads/:id/'
  method: MethodMap.GET
  params: { id: number }
  response: { upload_request: ResourceUploadRequest }
  errors: ManagementErrors
}

export type APIManagementUploadReview = {
  endpoint: '/api/management/uploads/:id/'
  method: MethodMap.POST
  params: { id: number }
  query: {
    action: 'approve' | 'reject' | 'retry'
    expected_revision: number
    target_path?: string
    reason?: string
  }
  response: { upload_request: ResourceUploadRequest }
  errors: ManagementErrors
}
