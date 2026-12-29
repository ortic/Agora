import { api, type ChatData, type Message } from './api'

/**
 * Chats as they were last seen, so that opening one shows it at once while the server's copy
 * loads, and only what changed since has to be sent: the last few in memory (switching between chats), the last {@link KEPT} in the browser's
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

const reading = new Map<string, Promise<ChatData | null>>()

/** The copy in memory or in IndexedDB (read once, also when asked for twice at the same time). */
export function cachedChat(id: string, user: string): Promise<ChatData | null> {
  const now = cachedChatNow(id, user)
  if (now) return Promise.resolve(now)
  const key = `${user} ${id}`
  let r = reading.get(key)
  if (!r) {
    r = readChat(id, user).finally(() => reading.delete(key))
    reading.set(key, r)
  }
  return r
}

async function readChat(id: string, user: string): Promise<ChatData | null> {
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

/**
 * The chat from the server. With messages the app has already (`have`, as of `syncedAt`) only what
 * changed since is sent, and `messages` are all of them again: those that didn't change are the
 * same objects as before.
 */
export async function fetchChat(id: string, have?: Message[], syncedAt?: string): Promise<ChatData> {
  if (have?.length && syncedAt) {
    const { ids, ...d } = await api.get<ChatData>(`/chats/${id}?since=${encodeURIComponent(syncedAt)}`)
    // (a server that doesn't know `since` sends the whole chat, without `ids`)
    if (!ids) return d
    const byId = new Map(have.map((m) => [m.id, m]))
    for (const m of d.messages) byId.set(m.id, m)
    // `ids` is read after the messages: one written in between is missing here, as is one the copy lacks
    if (ids.every((i) => byId.has(i))) return { ...d, messages: ids.map((i) => byId.get(i)!) }
  }
  return api.get<ChatData>(`/chats/${id}`)
}

/** Opens a chat: what changed since the copy kept here, or all of it without one. */
export async function openChat(id: string, user: string): Promise<ChatData> {
  const kept = await cachedChat(id, user)
  return fetchChat(id, kept?.messages, kept?.syncedAt)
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
