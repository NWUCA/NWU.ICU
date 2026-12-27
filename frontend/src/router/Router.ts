import { setPageMetadata } from '@/lib/pageMetadata'
import { managementNavigationNeedsReload } from '@/lib/managementRoute'
import { createRouter, createWebHistory, RouteRecordRaw, START_LOCATION } from 'vue-router'
import { checkLoginStatus } from '@/lib/logins'

const courseReviewRoutes = [
  {
    path: '/review/timeline',
    component: () => import('@/views/courseReview/ReviewTimeline.vue'),
    meta: {
      pageTitle: '时间线',
    },
  },
  {
    name: 'courseReviewItem',
    path: '/review/course/:id(\\d+)',
    component: () => import('@/views/courseReview/Course.vue'),
    meta: {
      pageTitle: '课程评价',
    },
  },
  {
    name: 'teacherReviewItem',
    path: '/review/teacher/:id(\\d+)',
    component: () => import('@/views/courseReview/Teacher.vue'),
    meta: {
      pageTitle: '教师评价',
    },
  },
  {
    path: '/review/course',
    component: () => import('@/views/courseReview/CourseList.vue'),
    meta: {
      pageTitle: '课程评价|课程列表',
    },
  },
  {
    path: '/review/teacher',
    component: () => import('@/views/courseReview/TeacherList.vue'),
    meta: {
      pageTitle: '课程评价|教师列表',
    },
  },

] satisfies RouteRecordRaw[]

const userRoutes = [
  {
    path: '/login',
    name: 'login',
    component: () => import('@/views/user/Login.vue'),
    meta: {
      pageTitle: '登录/注册',
    },
  },
  {
    path: '/user/:id',
    name: 'userProfile',
    component: () => import('@/views/user/Profile.vue'),
    props: true,
    meta: {
      pageTitle: '用户资料',
      requiresAuth: false,
    },
  },
  {
    path: '/user/settings',
    name: 'settings',
    meta: {
      pageTitle: '设置',
      requiresAuth: true,
      loginReason: '请先登录或注册，再管理账户设置',
      loginSuccessMessage: '登录成功，正在打开账户设置',
    },
    component: () => import('@/views/user/Settings.vue'),
    children: [
      {
        name: 'profileSettings',
        path: 'profile',
        component: () => import('@/components/settings/ProfileSettings.vue'),
      },
      {
        name: 'emailSettings',
        path: 'email',
        component: () => import('@/components/settings/EmailSettings.vue'),
      },
      {
        name: 'passwordSettings',
        path: 'password',
        component: () => import('@/components/settings/PasswordSettings.vue'),
      },
      {
        name: 'privateSettings',
        path: 'private',
        component: () => import('@/components/settings/PrivateSettings.vue'),
      },
    ],
  },
  {
    path: '/user/forget-password',
    name: 'forgetPassword',
    component: () => import('@/views/user/ForgetPassword.vue'),
    meta: {
      pageTitle: '忘记密码',
    },
  },
  {
    path: '/user/activate',
    name: 'userActivate',
    component: () => import('@/views/user/UserActivate.vue'),
    meta: {
      pageTitle: '账号激活',
    },
  },
  {
    path: '/user/bind-college-email',
    alias: ['/user/bind-college-mail', '/user/bind-college-email/'],
    name: 'bindCollegeMail',
    component: () => import('@/views/user/UserActivate.vue'),
    meta: {
      pageTitle: '验证学校邮箱',
      requiresAuth: true,
      loginReason: '请先登录或注册，再验证学校邮箱',
      loginSuccessMessage: '登录成功，正在继续验证学校邮箱',
    },
  },
] satisfies RouteRecordRaw[]

const messageRoutes = [
  {
    path: '/message',
    name: 'message',
    component: () => import('@/views/message/PMLayout.vue'),
    meta: {
      pageTitle: '消息',
      requiresAuth: true,
      loginReason: '请先登录或注册，再查看消息',
      loginSuccessMessage: '登录成功，正在打开消息',
    },
    children: [
      {
        path: 'inbox',
        name: 'inbox',
        component: () => import('@/components/message/InBox.vue'),
        meta: {
          pageTitle: '我的消息',
        },
      },
      {
        path: 'replies',
        name: 'replies',
        component: () => import('@/components/message/Replies.vue'),
        meta: {
          pageTitle: '回复我的',
        },
      },
      {
        path: 'likes',
        name: 'likes',
        component: () => import('@/components/message/Likes.vue'),
        meta: {
          pageTitle: '收到的赞',
        },
      },
      {
        path: 'system',
        name: 'system',
        component: () => import('@/components/message/SystemNotifications.vue'),
        meta: {
          pageTitle: '系统通知',
        },
      },
    ],
  },
] satisfies RouteRecordRaw[]

const systemInfoRoutes = [
  {
    path: '/:pathMatch(.*)*',
    name: '404',
    component: () => import('@/components/infoNErrors/404.vue'),
    meta: {
      pageTitle: '404 - 页面未找到',
    },
  },
  {
    path: '/403',
    name: '403',
    component: () => import('@/components/infoNErrors/403.vue'),
    meta: {
      pageTitle: '403 - 访问被拒绝',
    },
  },
  {
    path: '/500',
    name: '500',
    component: () => import('@/components/infoNErrors/500.vue'),
    meta: {
      pageTitle: '500 - 服务器错误',
    },
  },
] satisfies RouteRecordRaw[]

const diskRouters = [
  {
    path: '/disk/:path(.*)*',
    name: 'disk',
    component: () => import('@/views/disk/Disk.vue'),
    meta: {
      pageTitle: '资料下载',
    },
  }
] satisfies RouteRecordRaw[]

const resourceUploadRoutes = [
  {
    path: '/upload',
    name: 'resourceUpload',
    component: () => import('@/views/upload/ResourceUpload.vue'),
    meta: {
      pageTitle: '分享资料',
      requiresAuth: false,
      loginReason: '注册或登录后即可使用个人上传额度',
      loginSuccessMessage: '登录成功，正在继续投稿',
    },
  },
] satisfies RouteRecordRaw[]

const guestbookRoutes = [
  {
    path: '/guestbook',
    name: 'guestbook',
    component: () => import('@/views/guestbook/Guestbook.vue'),
    meta: { pageTitle: '留言板' },
  },
  {
    path: '/guestbook/:id(\\d+)',
    name: 'guestbookDetail',
    component: () => import('@/views/guestbook/GuestbookDetail.vue'),
    meta: { pageTitle: '留言板讨论' },
  },
  {
    path: '/announcements',
    alias: '/blog',
    name: 'announcements',
    component: () => import('@/views/guestbook/Guestbook.vue'),
    meta: { pageTitle: '公告栏' },
  },
  {
    path: '/announcements/:id(\\d+)',
    alias: '/blog/:id(\\d+)',
    name: 'announcementDetail',
    component: () => import('@/views/guestbook/GuestbookDetail.vue'),
    meta: { pageTitle: '公告栏讨论' },
  },
] satisfies RouteRecordRaw[]

const routes = [
  {
    path: '/connection-error',
    name: 'connectionError',
    component: () => import('@/views/ConnectionError.vue'),
    meta: { pageTitle: '连接失败' },
  },
  {
    path: '/manage/:section(uploads|announcements|files|notifications|reports|monitoring|about)?',
    name: 'manage',
    component: () => import('@/views/manage/Manage.vue'),
    meta: { pageTitle: '管理员面板', isManagement: true },
  },
  {
    path: '/about',
    name: 'about',
    component: () => import('@/views/About.vue'),
    meta: { pageTitle: '关于本站' },
  },
  ...courseReviewRoutes,
  ...userRoutes,
  ...messageRoutes,
  ...diskRouters,
  ...resourceUploadRoutes,
  ...guestbookRoutes,
  {
    path: '/',
    component: () => import('@/views/Home.vue'),
    meta: {
      pageTitle: '主页',
    },
  },
  {
    path: '/home',
    name: 'home',
    component: () => import('@/views/Home.vue'),
    meta: {
      pageTitle: '主页',
    },
  },
  ...systemInfoRoutes,
] as RouteRecordRaw[]

const Router = createRouter({
  history: createWebHistory(),
  routes,
  scrollBehavior: (to, from, savedPosition) => {
    if (savedPosition) {
      return savedPosition
    } else if (to.name === 'courseReviewItem' && to.path === from.path) {
      return false
    } else if (to.name === 'disk' && (to.path === from.path || from === START_LOCATION)) {
      return false
    } else {
      return { top: 0 }
    }
  },

})

Router.beforeEach(async (to, from) => {
  if (to.name === 'disk' && to.path.endsWith('/')) {
    return { path: to.path.replace(/\/+$/, ''), query: to.query, hash: to.hash, replace: true }
  }
  // Only the server-rendered preview document permits Blob frames. In
  // particular a login redirect cannot reuse the login page's frame policy.
  if (from !== START_LOCATION && to.name === 'disk' && to.query.preview === '1') {
    if (from.name === 'login') window.location.replace(to.fullPath)
    else window.location.assign(to.fullPath)
    return false
  }
  // Enter management through a clean document so analytics/error tracking
  // initialized by the public application cannot observe the admin surface.
  if (to.meta?.isManagement && managementNavigationNeedsReload(window.location.pathname, to.path)) {
    window.location.assign(to.fullPath)
    return false
  }
  // Check for login required
  if (to.meta?.requiresAuth) {
    try {
      if (!(await checkLoginStatus({ initial: from === START_LOCATION }))) {
        return { name: 'login', query: { redirect: to.fullPath } }
      }
    } catch {
      return { name: 'connectionError', query: { redirect: to.fullPath } }
    }
  }
  return
})

Router.afterEach((to, from, failure) => {
  if (failure) return
  // Query/hash changes retain metadata loaded by the current detail page.
  if (to.path === from.path && from.matched.length) return
  setPageMetadata({ title: (to.meta?.pageTitle as string) || '主页', noindex: !!to.meta.requiresAuth || to.name === 'manage' || ['404', '403', '500'].includes(String(to.name)) })
})

export default Router
