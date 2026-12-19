export function needsDownloadHandoff(): boolean {
  return (
    window.self !== window.top ||
    /DingTalk|MicroMessenger/i.test(navigator.userAgent)
  )
}

// Only public, stable catalog entries may leave the webview. Keep the encoded
// pathname intact, especially for filenames containing Chinese or a literal '+'.
export function installerLink(
  path: string,
  origin = window.location.origin,
  userAgent = navigator.userAgent,
) {
  if (!path) return null
  try {
    const url = new URL(path, origin)
    if (
      url.origin !== origin ||
      !/^https?:$/.test(url.protocol) ||
      url.username ||
      url.password ||
      url.search ||
      url.hash
    )
      return null
    const fileName =
      /^\/files\/([^/\\]+\.(?:exe|msi|dmg|pkg|deb|rpm|appimage|apk))$/i.exec(
        decodeURIComponent(url.pathname),
      )?.[1]
    if (
      !fileName &&
      !/^\/download\/releases\/[1-9]\d*\/(?:windows|macos|linux|android)$/.test(
        url.pathname,
      )
    )
      return null
    const dingTalk = /DingTalk/i.test(userAgent)
    const android = dingTalk && /Android/i.test(userAgent)
    return {
      href: url.href,
      fileName,
      dingTalk,
      intent: android
        ? `intent://${url.host}${url.pathname}#Intent;scheme=${url.protocol.slice(0, -1)};action=android.intent.action.VIEW;category=android.intent.category.BROWSABLE;S.browser_fallback_url=${encodeURIComponent(url.href)};end`
        : undefined,
    }
  } catch {
    return null
  }
}
