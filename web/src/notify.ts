// Notifications of the browser: when a chat waits for the person (a call they have to allow).
// Off unless the person turns them on in the settings; kept per browser. They come while Agora
// is open in a tab (also in the background), not when no tab is open.

import { useSyncExternalStore } from 'react'

const KEY = 'agora-notify'
const SW = '/notify-sw.js'

export interface NotifyPrefs {
  /** notify when a chat waits for the person */
  waiting: boolean
}

const DEFAULTS: NotifyPrefs = { waiting: false }

export function getNotifyPrefs(): NotifyPrefs {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? '{}') }
  } catch {
    return DEFAULTS
  }
}

const listeners = new Set<() => void>()
let snapshot = getNotifyPrefs()

function setNotifyPrefs(p: Partial<NotifyPrefs>) {
  snapshot = { ...snapshot, ...p }
  try {
    localStorage.setItem(KEY, JSON.stringify(snapshot))
  } catch {
    // storage unavailable: for this page only
  }
  listeners.forEach((l) => l())
}

export function useNotifyPrefs(): NotifyPrefs {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l)
      return () => listeners.delete(l)
    },
    () => snapshot,
  )
}

/** Why this browser can't notify, or null when it can. */
export function notifyProblem(): string | null {
  if (!('Notification' in window)) return "This browser can't show notifications."
  if (!window.isSecureContext) return 'Notifications need Agora to be opened over HTTPS.'
  if (Notification.permission === 'denied') return "Notifications are blocked for this site: allow them in the browser's site settings, then turn them on here."
  return null
}

/** Asks the browser for permission and turns notifications on; false when it wasn't given. */
export async function enableNotifications(): Promise<boolean> {
  if (notifyProblem()) return false
  const permission = Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission()
  if (permission !== 'granted') return false
  await registration()
  setNotifyPrefs({ waiting: true })
  return true
}

export function disableNotifications() {
  setNotifyPrefs({ waiting: false })
}

/** Whether a notification would be shown now. */
export function notifying(): boolean {
  return snapshot.waiting && 'Notification' in window && Notification.permission === 'granted'
}

/** The service worker that shows notifications (phones can't show them without one). */
async function registration(): Promise<ServiceWorkerRegistration | null> {
  if (!('serviceWorker' in navigator)) return null
  try {
    await navigator.serviceWorker.register(SW)
    return await navigator.serviceWorker.ready
  } catch {
    return null
  }
}

/**
 * Shows a notification that opens `url` in the app when clicked. `tag` keeps one notification
 * per thing, also when several tabs show it.
 */
export async function notify(title: string, body: string, url: string, tag: string, open: (url: string) => void) {
  if (!notifying()) return
  const reg = await registration()
  if (reg) {
    try {
      await reg.showNotification(title, { body, tag, icon: '/favicon.svg', data: { url } })
      return
    } catch {
      // fall back to a notification of the page
    }
  }
  try {
    const n = new Notification(title, { body, tag, icon: '/favicon.svg' })
    n.onclick = () => {
      window.focus()
      open(url)
      n.close()
    }
  } catch {
    // the browser shows notifications only through a service worker
  }
}

/** Follows clicks on notifications that the service worker passes to this tab. */
export function onNotificationClick(open: (url: string) => void): () => void {
  if (!('serviceWorker' in navigator)) return () => {}
  const handle = (e: MessageEvent) => {
    if (e.data?.type === 'agora-open' && typeof e.data.url === 'string') open(e.data.url)
  }
  navigator.serviceWorker.addEventListener('message', handle)
  return () => navigator.serviceWorker.removeEventListener('message', handle)
}
