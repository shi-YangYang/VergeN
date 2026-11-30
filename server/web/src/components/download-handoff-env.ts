export function needsDownloadHandoff(): boolean {
  return (
    window.self !== window.top ||
    /DingTalk|MicroMessenger/i.test(navigator.userAgent)
  )
}
