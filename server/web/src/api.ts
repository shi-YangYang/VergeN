import {
  adminToken,
  expireAdminSession,
  refreshAdminAccess,
} from './admin-session'

export interface AdminUser {
  id: number
  username: string
  display_name: string
  dingtalk_userid: string
  role: string
  status: string
  created_at: number
  last_seen_at: number | null
  last_version: string
  last_os: string
}

export interface AdminSettings {
  managed_flags: {
    allow_edit_profiles: boolean
  }
  updater_manifest: string
  dingtalk_app_key: string
  dingtalk_app_secret_set: boolean
  dingtalk_agent_id: string
  dingtalk_corp_id: string
}

export interface AdminAnnouncement {
  id: number
  title: string
  content: string
  enabled: boolean
  created_at: number
  updated_at: number
}

export async function listAnnouncements() {
  return request<{ announcements: AdminAnnouncement[] }>('/admin/announcements')
}

export async function createAnnouncement(title: string, content: string) {
  return request<{ announcement: AdminAnnouncement }>('/admin/announcements', {
    method: 'POST',
    body: { title, content },
  })
}

export async function updateAnnouncement(
  id: number,
  title: string,
  content: string,
) {
  return request<null>(`/admin/announcements/${id}`, {
    method: 'POST',
    body: { title, content },
  })
}

export async function setAnnouncementEnabled(id: number, enabled: boolean) {
  return request<null>(`/admin/announcements/${id}/enable`, {
    method: 'POST',
    body: { enabled },
  })
}

export async function deleteAnnouncement(id: number) {
  return request<null>(`/admin/announcements/${id}`, { method: 'DELETE' })
}

export interface DashboardStats {
  total_users: number
  disabled_users: number
  online: number
  active_24h: number
  online_window_seconds: number
  version_distribution: Record<string, number>
  os_distribution: Record<string, number>
}

async function request<T>(
  path: string,
  options: { method?: string; body?: unknown; retried?: boolean } = {},
): Promise<T> {
  const token = adminToken()
  const response = await fetch(`/api/v1${path}`, {
    method: options.method ?? 'GET',
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  })
  const text = await response.text()
  const data = text ? JSON.parse(text) : null
  if (!response.ok) {
    if (
      response.status === 401 &&
      !options.retried &&
      data?.error?.code === 'invalid_access_token'
    ) {
      if (await refreshAdminAccess()) {
        return request<T>(path, { ...options, retried: true })
      }
      // The refresh token died too: drop the stale identity so the next
      // view lands on the login card instead of failing forever.
      expireAdminSession()
    }
    const message =
      data?.error?.code === 'invalid_updater'
        ? '签名校验失败：请使用所选更新文件同一次构建生成的 .sig 文件，并确认版本号与签名密钥正确'
        : data?.error?.code === 'release_role_changed'
          ? '版本状态已变化，本次未删除。请查看最新版本列表后重新确认。'
          : (data?.error?.message ?? `请求失败 (${response.status})`)
    throw new Error(message)
  }
  return data as T
}

export const listUsers = () => request<{ users: AdminUser[] }>('/admin/users')

export const createUser = (
  username: string,
  password: string,
  role: 'user' | 'admin',
) =>
  request<{ user: AdminUser }>('/admin/users', {
    method: 'POST',
    body: { username, password, role },
  })

export const deleteUser = (id: number) =>
  request<null>(`/admin/users/${id}`, {
    method: 'DELETE',
  })

export const setUserPassword = (id: number, password: string) =>
  request<null>(`/admin/users/${id}/password`, {
    method: 'POST',
    body: { password },
  })

export const setUserDingtalk = (id: number, dingtalkUserid: string) =>
  request<null>(`/admin/users/${id}/dingtalk`, {
    method: 'POST',
    body: { dingtalk_userid: dingtalkUserid },
  })

export interface AdminSubscription {
  id: number
  name: string
  url: string
  enabled: boolean
  created_at: number
}

export async function listSubscriptions() {
  return request<{ subscriptions: AdminSubscription[] }>('/admin/subscriptions')
}

export async function createSubscription(name: string, url: string) {
  return request<{ subscription: AdminSubscription }>('/admin/subscriptions', {
    method: 'POST',
    body: { name, url },
  })
}

export async function updateSubscription(
  id: number,
  name: string,
  url: string,
) {
  return request<null>(`/admin/subscriptions/${id}`, {
    method: 'POST',
    body: { name, url },
  })
}

export async function setSubscriptionEnabled(id: number, enabled: boolean) {
  return request<null>(`/admin/subscriptions/${id}/enable`, {
    method: 'POST',
    body: { enabled },
  })
}

export async function deleteSubscription(id: number) {
  return request<null>(`/admin/subscriptions/${id}`, { method: 'DELETE' })
}

export const getSettings = () => request<AdminSettings>('/admin/settings')

export type SettingsPatch = Partial<{
  managed_flags: AdminSettings['managed_flags']
  updater_manifest: string
  dingtalk_app_key: string
  dingtalk_app_secret: string
  dingtalk_agent_id: string
  dingtalk_corp_id: string
}>

export const patchSettings = (patch: SettingsPatch) =>
  request<AdminSettings>('/admin/settings', { method: 'POST', body: patch })

export const getDashboard = () => request<DashboardStats>('/admin/dashboard')

export interface AdminRelease {
  id: number
  version: string
  notes: string
  win_url: string
  linux_url: string
  mac_url: string
  android_url: string
  pub_date: number
  created_at: number
  updater_platforms?: string[]
}

export const listReleases = () =>
  request<{ releases: AdminRelease[] }>('/admin/releases')

export async function createRelease(payload: {
  version: string
  notes: string
  base_url: string
  packages: Partial<Record<PackageFile['platform'], string>>
  updater: Record<string, UpdaterPackage>
}) {
  return request<{ release: AdminRelease }>('/admin/releases', {
    method: 'POST',
    body: payload,
  })
}

export async function deleteRelease(
  id: number,
  expected: 'current' | 'history',
) {
  return request<null>(`/admin/releases/${id}?expected=${expected}`, {
    method: 'DELETE',
  })
}

export interface PackageFile {
  name: string
  size: string
  platform: 'windows' | 'macos' | 'linux' | 'android'
  kind?: 'installer' | 'updater'
}

export async function downloadAdminPackage(name: string) {
  const { url } = await request<{ url: string }>(
    `/admin/packages/${encodeURIComponent(name)}/download`,
  )
  const target = new URL(url, window.location.origin)
  if (
    target.origin !== window.location.origin ||
    target.username ||
    target.password ||
    decodeURIComponent(target.pathname) !== `/files/${name}`
  )
    throw new Error('下载地址与所选文件不符，请重新获取')
  window.location.assign(target.href)
}

export const listPackages = () =>
  request<{ packages: PackageFile[] }>('/admin/packages')

export interface UpdaterPackage {
  name: string
  signature: string
  signature_name: string
}

export const verifyPackageSignature = (
  payload: UpdaterPackage & { target: string; version: string },
) =>
  request<null>('/admin/packages/verify-signature', {
    method: 'POST',
    body: payload,
  })

export const deletePackage = (name: string) =>
  request<null>(`/admin/packages/${encodeURIComponent(name)}`, {
    method: 'DELETE',
  })

export function uploadPackage(
  file: File,
  target: { platform: PackageFile['platform']; kind: 'installer' | 'updater' },
  onProgress: (loaded: number, total: number) => void,
): Promise<{ package: PackageFile }> {
  const send = (retried: boolean): Promise<{ package: PackageFile }> =>
    new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest()
      xhr.open('POST', `/api/v1/admin/packages?${new URLSearchParams(target)}`)
      const token = adminToken()
      if (token) xhr.setRequestHeader('Authorization', `Bearer ${token}`)
      xhr.upload.onprogress = (event) => {
        if (event.lengthComputable) onProgress(event.loaded, event.total)
      }
      xhr.onerror = () => reject(new Error('上传失败，请检查网络连接后重试'))
      xhr.onabort = () => reject(new Error('上传已取消'))
      xhr.onload = async () => {
        try {
          let data
          try {
            data = JSON.parse(xhr.responseText)
          } catch {
            throw new Error(`上传失败 (${xhr.status})，请检查服务器上传配置`)
          }
          if (xhr.status >= 200 && xhr.status < 300) {
            resolve(data)
            return
          }
          if (
            xhr.status === 401 &&
            !retried &&
            data?.error?.code === 'invalid_access_token'
          ) {
            if (await refreshAdminAccess()) {
              onProgress(0, file.size)
              resolve(await send(true))
              return
            }
            expireAdminSession()
          }
          const message =
            xhr.status === 409
              ? '同名安装包已存在，请先删除旧文件，或修改文件名后上传'
              : xhr.status === 413
                ? '安装包超出上传大小限制，单个文件最多 512 MiB'
                : data?.error?.code === 'package_platform_mismatch'
                  ? '文件格式与所选系统或用途不符，请重新选择文件'
                  : (data?.error?.message ?? `上传失败 (${xhr.status})`)
          reject(new Error(message))
        } catch (err) {
          reject(err)
        }
      }
      const body = new FormData()
      body.append('file', file, file.name)
      xhr.send(body)
    })
  return send(false)
}

export interface DownloadRelease {
  id: number
  version: string
  notes: string
  win_url: string
  linux_url: string
  mac_url: string
  android_url: string
  pub_date: number
  created_at: number
}

export interface EmployeeDownloads {
  releases: DownloadRelease[]
  packages: PackageFile[]
}

export async function fetchDownloadReleases(): Promise<EmployeeDownloads> {
  const response = await fetch('/api/v1/download/releases', {
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(`请求失败 (${response.status})`)
  const data = (await response.json()) as EmployeeDownloads
  return {
    releases: data.releases ?? [],
    packages: data.packages ?? [],
  }
}

export interface IOSSubscription {
  address_preview: string
  id: number
  status: 'available' | 'assigned' | 'revoked'
  employee: string
  assigned_at: number
}

export const listIOSSubscriptions = () =>
  request<{ items: IOSSubscription[] | null }>('/admin/ios/subscriptions')
export const getIOSSubscriptionAddress = (id: number) =>
  request<{ url: string }>(`/admin/ios/subscriptions/${id}`)
export const importIOSSubscriptions = (text: string) =>
  request<{ added: number; skipped: number }>(
    '/admin/ios/subscriptions/import',
    { method: 'POST', body: { text } },
  )
export const revokeIOSSubscription = (id: number) =>
  request('/admin/ios/subscriptions/' + id, { method: 'DELETE' })

export async function claimIOSSubscription(
  signal?: AbortSignal,
): Promise<string> {
  const response = await fetch('/api/v1/download/ios/claim', {
    method: 'POST',
    signal,
    headers: { 'Content-Type': 'application/json' },
    cache: 'no-store',
  })
  if (response.status === 401) {
    window.location.replace('/download/ios')
    throw new Error('正在跳转到钉钉登录…')
  }
  const result = await response.json()
  if (!response.ok) throw new Error(result.error?.message || '领取失败，请重试')
  return result.url
}
