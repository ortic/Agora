import type { ChatData } from './api'

/**
 * Chats as they were last seen, so that opening one shows it at once while the server's copy
 * loads: the last few in memory (switching between chats), the last {@link KEPT} in the browser's
 * IndexedDB (a reload, a new tab). Only for the person who saw them; emptied when they sign out.
 * Everything here is best effort: without IndexedDB (private windows of some browsers) chats
 * simply load from the server as before.
 */

const DB = 'agora-chats'
const STORE = 'chats'
const KEPT = 30
const IN_MEMORY = 8

type Entry = { id: string; user: string; at: number; data: ChatData }

const memory = new Map<string, Entry>()

let opened: Promise<IDBDatabase | null> | null = null
function db(): Promise<IDBDatabase | null> {
  opened ??= new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB, 1)
      req.onupgradeneeded = () => req.result.createObjectStore(STORE, { keyPath: 'id' }).createIndex('at', 'at')
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => resolve(null)
      req.onblocked = () => resolve(null)
    } catch {
      resolve(null)
    }
  })
  return opened
}

function done<T>(req: IDBRequest<T>): Promise<T | undefined> {
  return new Promise((resolve) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => resolve(undefined)
  })
}

function remember(e: Entry) {
  memory.delete(e.id)
  memory.set(e.id, e)
  while (memory.size > IN_MEMORY) memory.delete(memory.keys().next().value!)
}

/** The copy in memory, right away (no flash of an empty page when switching chats). */
export function cachedChatNow(id: string, user: string): ChatData | null {
  const e = memory.get(id)
  return e && e.user === user ? e.data : null
}

export async function cachedChat(id: string, user: string): Promise<ChatData | null> {
  const now = cachedChatNow(id, user)
  if (now) return now
  const d = await db()
  if (!d) return null
  try {
    const e = (await done(d.transaction(STORE).objectStore(STORE).get(id))) as Entry | undefined
    if (!e || e.user !== user) return null
    remember(e)
    return e.data
  } catch {
    return null
  }
}

/** Keeps a chat as it is now (answers still being written are fetched again anyway). */
export async function keepChat(user: string, data: ChatData) {
  const e: Entry = { id: data.chat.id, user, at: Date.now(), data: { ...data, live: [] } }
  remember(e)
  const d = await db()
  if (!d) return
  try {
    const tx = d.transaction(STORE, 'readwrite')
    const store = tx.objectStore(STORE)
    store.put(e)
    // only the most recent ones
    const keys = await done(store.index('at').getAllKeys())
    if (keys && keys.length > KEPT) for (const k of keys.slice(0, keys.length - KEPT)) store.delete(k)
  } catch {
    // full or unavailable: it loads from the server next time
  }
}

export async function dropChat(id: string) {
  memory.delete(id)
  const d = await db()
  try {
    d?.transaction(STORE, 'readwrite').objectStore(STORE).delete(id)
  } catch {
    // nothing kept
  }
}

/** Signing out: nothing of the person's chats stays in this browser. */
export async function clearChats() {
  memory.clear()
  const d = await db()
  if (!d) return
  try {
    await done(d.transaction(STORE, 'readwrite').objectStore(STORE).clear())
  } catch {
    // nothing kept
  }
}
