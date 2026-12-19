import { describe, expect, it } from 'vitest'

import { installerLink } from '../../components/download-handoff-env'

const origin = 'https://ops.example.com:8443'
const android = 'Android; DingTalk/7.0'

describe('public installer links', () => {
  it('hands the exact file to Android without forcing a specific browser', () => {
    const name = '安卓 新版+1.apk'
    const path = '/files/' + encodeURIComponent(name).replace('%2B', '+')
    const link = installerLink(path, origin, android)
    expect(link?.fileName).toBe(name)
    expect(
      installerLink('/files/' + encodeURIComponent(name), origin, android)
        ?.fileName,
    ).toBe(name)
    expect(link?.intent).toBe(
      `intent://ops.example.com:8443${path}#Intent;scheme=https;action=android.intent.action.VIEW;category=android.intent.category.BROWSABLE;S.browser_fallback_url=${encodeURIComponent(origin + path)};end`,
    )
  })

  it('keeps version links intact and skips intents outside DingTalk on Android', () => {
    const path = '/download/releases/7/windows'
    expect(installerLink(path, origin, android)?.intent).toContain(path)
    expect(installerLink(path, origin, 'Android Chrome')).toMatchObject({
      href: origin + path,
      intent: undefined,
      dingTalk: false,
    })
    expect(installerLink(path, origin, 'iPhone DingTalk')).toMatchObject({
      href: origin + path,
      intent: undefined,
      dingTalk: true,
    })
  })

  it('does not hand off private or non-catalog targets', () => {
    for (const path of [
      '/files/app.apk?ticket=abc',
      '/files/app.apk#private',
      '/files/VergeN.app.tar.gz',
      '/files/a%2fb.apk',
      '/download/ios',
      '/download/releases/7/other',
      'https://other.example/files/app.apk',
      'javascript:alert(1)',
    ])
      expect(installerLink(path, origin, android), path).toBeNull()
  })
})
