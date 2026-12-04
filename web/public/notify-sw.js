// Agora's service worker: only for notifications (it caches nothing and handles no requests).
// A click on a notification brings an open Agora tab forward and opens the chat there, or
// opens a new tab when none is open.

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()))

self.addEventListener('notificationclick', (e) => {
  e.notification.close()
  const url = (e.notification.data && e.notification.data.url) || '/'
  e.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((tabs) => {
      const tab = tabs.find((t) => t.focused) || tabs[0]
      if (!tab) return self.clients.openWindow(url)
      tab.postMessage({ type: 'agora-open', url })
      return tab.focus()
    }),
  )
})
