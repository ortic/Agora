import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { Link, useLocation, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowUp,
  BookOpen,
  Bot,
  CalendarClock,
  Brain,
  Paperclip,
  X,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  FileText,
  Globe,
  Mic,
  Check,
  Volume2,
  Pencil,
  Plug,
  RefreshCw,
  Search,
  Server,
  Shrink,
  FolderKanban,
  FolderPlus,
  Settings2,
  SlidersHorizontal,
  Square,
  Terminal,
  TriangleAlert,
  Wrench,
  AudioLines,
  Film,
  Image as ImageIcon,
  FileDiff,
} from 'lucide-react'
import { cachedChat, cachedChatNow, fetchChat, keepChat, openChat } from '../chatCache'
import { api, ApiError, num, plural, streamEvents, usd, type Chat, type ChatData, type ConnectorInfo, type McpServerInfo, type Me, type Message, type ModelInfo, type Part, type ProjectSummary, type StreamEvent, type Activity, type ToolPart, type AttachmentIn, type CloudInfo, type ScheduleInfo, type QueuedItem, type QueueInfo, type QueueChange } from '../api'
import { CopyButton, Dialog, hostOf, Markdown } from '../ui'
import { CloudMenu } from '../components/CloudMenu'
import { ChangesPanel, fileChanges } from '../components/ChangesPanel'
import { conversationTurn, dictationProblem, endConversation, getSpeechPrefs, holdConversation, inConversation, QUIET_MS, read, startConversation, stopReading, turn, useConversation, useDictation, useReading, type SpeechMode } from '../speech'


/** files of a message typed on the start page, until its chat exists (too large for the router's state) */
let pendingFiles: AttachmentIn[] = []

/** Where the person was reading in a chat: kept for the tab, so a page the phone reloads in the background comes back there. */
interface ReadPos {
  /** the last message of the chat when this was noted: a chat that went on since opens at its end */
  leaf: string | null
  /** the first message in view and where its top was, in px below the top of the thread; null: at the end */
  at: { id: string; top: number } | null
}
const posKey = (chat: string) => `agora.pos.${chat}`
function loadPos(chat: string): ReadPos | null {
  try {
    const stored = sessionStorage.getItem(posKey(chat))
    if (stored) return JSON.parse(stored) as ReadPos
  } catch {
    // nothing stored, or unreadable
  }
  return null
}
function savePos(chat: string, pos: ReadPos) {
  try {
    sessionStorage.setItem(posKey(chat), JSON.stringify(pos))
  } catch {
    // storage unavailable
  }
}

const ATTACHABLE = ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'application/pdf']

/** How long pieces of a streamed answer are gathered before the page shows them. */
const STREAM_BATCH_MS = 60
/** Messages of a long chat shown at first (the newest); earlier ones come in steps of this many. */
const SHOWN_STEP = 30
/** Messages at the end that always get full layout (the others skip it while off screen). */
const LIVE_TAIL = 4

function readFile(f: File): Promise<AttachmentIn> {
  return new Promise((resolve, reject) => {
    const r = new FileReader()
    r.onerror = () => reject(new Error(`${f.name} could not be read`))
    r.onload = () => resolve({ name: f.name, mediaType: f.type, size: f.size, data: String(r.result).split(',')[1] ?? '' })
    r.readAsDataURL(f)
  })
}

/** A command typed in the message box (`/clear`, `/model opus`): runs here instead of being sent. */
export interface Command {
  name: string
  /** what may follow it, e.g. `<name>` */
  hint?: string
  description: string
  /** values offered after the name (`fill`: picking it puts it in the box to be completed) */
  options?: { value: string; label: string; sub?: string; fill?: boolean }[]
  run: (arg: string) => CommandResult | Promise<CommandResult>
}
export type CommandResult = { ok?: string; error?: string } | void

/** A message with its files (one given back to the message box). */
interface Queued {
  text: string
  files: AttachmentIn[]
}

/** Settings a chat started with `/clear` takes over from the one it was typed in. */
interface Carry {
  modelId: string | null
  webSearch: boolean
  knowledge: boolean | null
  mcp: boolean | null
  cloud: boolean
  effort: string | null
}

const onOff = (arg: string, now: boolean): boolean | null => {
  const a = arg.trim().toLowerCase()
  if (!a) return !now
  if (['on', 'yes', '1', 'true'].includes(a)) return true
  if (['off', 'no', '0', 'false'].includes(a)) return false
  return null
}

function download(name: string, text: string, type: string) {
  const url = URL.createObjectURL(new Blob([text], { type }))
  const a = document.createElement('a')
  a.href = url
  a.download = name
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

const fileSize = (n: number) => (n >= 1e6 ? `${(n / 1e6).toFixed(1)} MB` : `${Math.ceil(n / 1000)} kB`)

interface Pending {
  content: string
  modelId: string
  webSearch: boolean
  knowledge: boolean
  mcp: boolean
  cloud: boolean
  effort: string | null
}

const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max']

/** `5h`, `90m`, `1.5h`, `45` (minutes) → milliseconds; at most two days. */
function parseDuration(s: string): number | null {
  const m = /^(\d+(?:[.,]\d+)?)\s*(h|hrs?|hours?|m|mins?|minutes?)?$/i.exec(s.trim())
  if (!m) return null
  const n = parseFloat(m[1]!.replace(',', '.'))
  const ms = n * (m[2]?.toLowerCase().startsWith('h') ? 3_600_000 : 60_000)
  return ms > 0 && ms <= 48 * 3_600_000 ? ms : null
}

/** The person's time zone, for times of day in schedules. */
const timeZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'
const clip = (s: string, n: number) => {
  const one = s.replace(/\s+/g, ' ').trim()
  return one.length > n ? `${one.slice(0, n - 1)}…` : one
}

const clock = (iso: string) => {
  const d = new Date(iso)
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  return d.toDateString() === new Date().toDateString() ? time : `${d.toLocaleDateString([], { weekday: 'short' })} ${time}`
}

export function ChatPage({ me }: { me: Me }) {
  const { id } = useParams()
  const navigate = useNavigate()
  const location = useLocation()
  const qc = useQueryClient()
  const models = useQuery({ queryKey: ['models'], queryFn: () => api.get<ModelInfo[]>('/models') })
  const data = useQuery({ queryKey: ['chat', id], queryFn: () => openChat(id!, me.user?.id ?? ''), enabled: !!id, staleTime: Infinity, gcTime: 0 })

  const [messages, setMessages] = useState<Record<string, Message>>({})
  const [leafId, setLeafId] = useState<string | null>(null)
  const [title, setTitle] = useState<string>('New chat')
  const [modelId, setModelId] = useState<string | null>(null)
  const [webSearch, setWebSearch] = useState(false)
  const connectors = useQuery({ queryKey: ['connectors'], queryFn: () => api.get<ConnectorInfo[]>('/connectors'), staleTime: 60_000 })
  const sources = (connectors.data ?? []).filter((c) => c.connected)
  const [knowledge, setKnowledge] = useState<boolean | null>(null)
  const mcpServers = useQuery({ queryKey: ['mcp-servers'], queryFn: () => api.get<McpServerInfo[]>('/mcp-servers'), staleTime: 60_000 })
  // servers people sign in to themselves count once they have (Settings → Tools of your services)
  const connectedServers = (mcpServers.data ?? []).filter((s) => s.connected)
  const [mcpOn, setMcpOn] = useState<boolean | null>(null)
  const cloudInfo = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud'), staleTime: 60_000 })
  const [cloudOn, setCloudOn] = useState(false)
  // the environment chosen for this chat (otherwise the project's, or the person's default)
  const [cloudEnv, setCloudEnv] = useState<string | null>(null)
  const [effort, setEffort] = useState<string | null>(null)
  const [systemPrompt, setSystemPrompt] = useState<string>('')
  const [streamingId, setStreamingId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [showSettings, setShowSettings] = useState(false)
  // what a command did (shown under the message box for a moment)
  const [notice, setNotice] = useState<{ text: string; error?: boolean } | null>(null)
  useEffect(() => {
    if (!notice) return
    const t = setTimeout(() => setNotice(null), notice.error ? 6000 : 3500)
    return () => clearTimeout(t)
  }, [notice])
  // messages typed while an answer is written, kept by the server (which sends them when it ends);
  // held: why they wait for the person instead (the page is mounted once per chat: see App.tsx)
  const [queued, setQueued] = useState<QueuedItem[]>([])
  const [held, setHeld] = useState<string | null>(null)
  const setQueue = (q: QueueInfo | undefined) => {
    setQueued(q?.items ?? [])
    setHeld(q?.held ?? null)
  }
  // `/continue`: until when "continue" follows every answer (the server sends it)
  const [continueFor, setContinueFor] = useState<{ chat: string; until: string } | null>(null)
  // `/schedule`: the chat's prompt is sent on a schedule (by the server)
  const [scheduleFor, setScheduleFor] = useState<{ chat: string; s: ScheduleInfo } | null>(null)
  const [now, setNow] = useState(() => Date.now())
  // between sending and the answer's start (no second message may go out meanwhile)
  const [starting, setStarting] = useState(false)
  // the project: of the chat, or the one a new chat is started in (`/?project=…`)
  const [search, setSearch] = useSearchParams()
  const [chatProject, setChatProject] = useState<string | null>(null)
  const projectId = id ? chatProject : search.get('project')
  const projects = useQuery({ queryKey: ['projects'], queryFn: () => api.get<ProjectSummary[]>('/projects'), staleTime: 30_000 })
  const projectName = projects.data?.find((p) => p.id === projectId)?.name ?? (id && projectId === data.data?.chat.projectId ? data.data?.project : null)
  // a chat moves to another project (or out of one); a new chat is started in it
  const pickProject = (p: string | null) => {
    if (p === projectId) return
    if (!id) return setSearch(p ? { project: p } : {}, { replace: true })
    api.patch(`/chats/${id}`, { projectId: p })
      .then(() => {
        setChatProject(p)
        // (in another project the chat works where that project's chats do)
        setCloudEnv(null)
        qc.invalidateQueries({ queryKey: ['chats'] })
        qc.invalidateQueries({ queryKey: ['projects'] })
      })
      .catch((e) => setError(e instanceof Error ? e.message : String(e)))
  }
  // a new chat starts with Server as the person chose for the project
  const project = projects.data?.find((p) => p.id === projectId)
  const cloudDefault = !!project?.cloudDefault
  useEffect(() => {
    if (!id) setCloudOn(cloudDefault)
  }, [id, projectId, cloudDefault])
  useEffect(() => {
    if (!id) setCloudEnv(null)
  }, [id, projectId])
  const chooseEnv = (env: string) => {
    setCloudEnv(env)
    if (id) api.patch(`/chats/${id}`, { settings: { cloudEnv: env } }).catch((e) => setError(e instanceof Error ? e.message : String(e)))
  }
  const loadedFor = useRef<string | null>(null)
  /** as of when the messages here are the server's: only what changed since is loaded again */
  const syncedAt = useRef<string | undefined>(undefined)
  const messagesRef = useRef(messages)
  messagesRef.current = messages
  const threadRef = useRef<HTMLDivElement>(null)
  /** whether the thread follows its end (the reader didn't scroll up) */
  const stick = useRef(true)
  /** a reading position still to be scrolled to */
  const restore = useRef<{ id: string; top: number } | null>(null)
  const [shownCount, setShownCount] = useState(SHOWN_STEP)
  const shownId = useRef(id)
  shownId.current = id
  // the chat list points out chats with answers the person hasn't seen yet
  const markRead = useCallback(
    (chatId: string) => api.post(`/chats/${chatId}/read`).then(() => qc.invalidateQueries({ queryKey: ['chats'] }), () => {}),
    [qc],
  )

  // the copy of the chat kept in this browser (chatCache.ts): shown at once, until the server's is here
  const userId = me.user?.id ?? ''
  const [cached, setCached] = useState<ChatData | null>(() => (id ? cachedChatNow(id, userId) : null))
  useEffect(() => {
    if (!id || cached) return
    let gone = false
    cachedChat(id, userId).then((d) => !gone && d && setCached(d))
    return () => {
      gone = true
    }
  }, [id]) // eslint-disable-line react-hooks/exhaustive-deps
  const shownFrom = useRef<'cache' | 'server' | null>(null)
  /** the copy is shown and the server's is on its way: nothing is sent from it meanwhile */
  const refreshing = !!id && loadedFor.current !== id && shownFrom.current === 'cache'
  const chatRow = useRef<{ chat: Chat; project: string | null; parent?: ChatData['parent'] } | null>(null)

  // load the chat into local state: the copy kept here first (if any), then the server's (once per chat)
  useEffect(() => {
    const fresh = data.data && loadedFor.current !== data.data.chat.id ? data.data : null
    const d = fresh ?? (!shownFrom.current && !data.data && cached?.chat.id === id ? cached : null)
    if (!d) return
    const first = !shownFrom.current
    shownFrom.current = fresh ? 'server' : 'cache'
    if (fresh) loadedFor.current = fresh.chat.id
    chatRow.current = { chat: d.chat, project: d.project, parent: d.parent }
    const c = d.chat
    setMessages(Object.fromEntries(d.messages.map((m) => [m.id, m])))
    setLeafId(c.leafId)
    // back where the person was reading (the page was reloaded), if the chat didn't go on since
    const pos = first ? loadPos(c.id) : null
    if (pos?.at && pos.leaf === c.leafId) {
      const byId = new Map(d.messages.map((m) => [m.id, m]))
      let depth = 1
      let cur = c.leafId ? byId.get(c.leafId) : undefined
      while (cur && cur.id !== pos.at.id && depth <= byId.size) {
        cur = cur.parentId ? byId.get(cur.parentId) : undefined
        depth++
      }
      if (cur) {
        stick.current = false
        restore.current = pos.at
        setShownCount((n) => Math.max(n, depth))
      }
    }
    setTitle(c.title)
    setModelId(c.modelId)
    setWebSearch(!!c.settings.webSearch)
    setKnowledge(c.settings.knowledge ?? null)
    setMcpOn(c.settings.mcp ?? null)
    setCloudOn(!!c.settings.cloud)
    setCloudEnv(c.settings.cloudEnv ?? null)
    setEffort(c.settings.effort ?? null)
    setSystemPrompt(c.systemPrompt ?? '')
    setChatProject(c.projectId)
    setContinueFor(c.settings.continueUntil ? { chat: c.id, until: c.settings.continueUntil } : null)
    setScheduleFor(c.settings.schedule ? { chat: c.id, s: c.settings.schedule } : null)
    if (!fresh) return
    syncedAt.current = fresh.syncedAt
    setQueue(fresh.queue)
    for (const live of fresh.live) follow(live)
    markRead(c.id)
    if (userId) keepChat(userId, fresh)
  }, [data.data, cached]) // eslint-disable-line react-hooks/exhaustive-deps

  // a chat started with /clear takes over the settings of the one it was typed in
  useEffect(() => {
    const carry = (location.state as { carry?: Carry } | null)?.carry
    if (id || !carry) return
    setModelId(carry.modelId)
    setWebSearch(carry.webSearch)
    setKnowledge(carry.knowledge)
    setMcpOn(carry.mcp)
    setCloudOn(carry.cloud)
    setEffort(carry.effort)
    navigate(location.pathname + location.search, { replace: true, state: null })
  }, [location.state]) // eslint-disable-line react-hooks/exhaustive-deps

  const modelList = models.data ?? []
  const model = modelList.find((m) => m.id === modelId) ?? modelList.find((m) => m.id === me.defaultModelId) ?? modelList[0]
  // servers an administrator limited to other models aren't offered to this one
  const servers = connectedServers.filter((s) => !s.modelIds?.length || (!!model && s.modelIds.includes(model.id)))
  const effortShown = (model?.kind === 'anthropic' || model?.kind === 'claude_code') && model.reasoning
  // on by default once something is connected
  const useKnowledge = sources.length > 0 && !!model?.tools && (knowledge ?? true)
  const useMcp = servers.length > 0 && !!model?.tools && (mcpOn ?? true)
  // off unless the person turns it on: commands then run on the server
  const cloudAvailable = !!cloudInfo.data?.available
  const useCloud = cloudAvailable && !!model?.tools && cloudOn

  const applyEvent = useCallback((ev: StreamEvent, targetId: { current: string | null }) => {
    if (ev.type === 'start') {
      targetId.current = ev.assistantMessage.id
      setStreamingId(ev.assistantMessage.id)
      setMessages((ms) => ({ ...ms, [ev.userMessage.id]: ev.userMessage, [ev.assistantMessage.id]: ev.assistantMessage }))
      setLeafId(ev.assistantMessage.id)
      return
    }
    if (ev.type === 'title') {
      setTitle(ev.title)
      qc.invalidateQueries({ queryKey: ['chats'] })
      return
    }
    const tid = targetId.current
    if (!tid) return
    setMessages((ms) => {
      const m = ms[tid]
      if (!m) return ms
      switch (ev.type) {
        case 'snapshot':
          return { ...ms, [tid]: { ...m, content: ev.content, parts: ev.parts, activity: ev.activity ?? null } }
        case 'activity':
          return { ...ms, [tid]: { ...m, activity: ev.activity } }
        case 'text':
          return { ...ms, [tid]: { ...m, content: m.content + ev.d, activity: null } }
        case 'reasoning': {
          const parts = [...m.parts]
          const last = parts[parts.length - 1]
          if (last?.type === 'reasoning') parts[parts.length - 1] = { ...last, text: last.text + ev.d }
          else parts.push({ type: 'reasoning', text: ev.d })
          return { ...ms, [tid]: { ...m, parts, activity: null } }
        }
        case 'part': {
          const p = ev.part as Part & { id: string }
          const parts = [...m.parts]
          const i = parts.findIndex((x) => x.type === p.type && (x as { id?: string }).id === p.id)
          if (i >= 0) parts[i] = p
          else parts.push(p)
          return { ...ms, [tid]: { ...m, parts, activity: null } }
        }
        case 'done':
          return { ...ms, [tid]: ev.message }
        default:
          return ms
      }
    })
    if (ev.type === 'done') {
      // seen when it finished in front of the person
      if (ev.message.chatId === shownId.current) markRead(ev.message.chatId)
      else qc.invalidateQueries({ queryKey: ['chats'] })
      if (ev.message.status === 'complete' && ev.message.content && me.speech.output !== 'off' && (getSpeechPrefs().autoRead || inConversation())) read(me.speech.output, ev.message.id, ev.message.content)
    }
  }, [qc, markRead, me.speech.output])

  // reading stops with the chat it belongs to
  useEffect(() => stopReading, [id])

  // answers whose stream this page is reading (one reader each)
  const following = useRef(new Set<string>())
  // a stream broke off (phones drop connections when the browser goes to the background):
  // the chat is loaded again and its live answers followed, as soon as the page is visible and online
  const brokeOff = useRef(false)
  const reconnectTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const reconnectTries = useRef(0)

  /** Reads an answer's stream; true once the server has the message (its `start` came, or it was known). */
  async function run(path: string, body: unknown | undefined, knownId?: string): Promise<boolean> {
    const target = { current: knownId ?? null }
    if (knownId) setStreamingId(knownId)
    else setStarting(true)
    setError(null)
    let finished = false
    let accepted = !!knownId
    // pieces of text come many times a second: they are applied together, a few times a second
    // at most, so a long chat isn't drawn again for every one
    const pending: StreamEvent[] = []
    let timer: ReturnType<typeof setTimeout> | null = null
    const flush = () => {
      if (timer) clearTimeout(timer)
      timer = null
      for (const ev of pending.splice(0)) applyEvent(ev, target)
    }
    try {
      await streamEvents(path, body, (ev) => {
        if (ev.type === 'start') {
          accepted = true
          setStarting(false)
          following.current.add(ev.assistantMessage.id)
        }
        if (ev.type === 'done') finished = true
        pending.push(ev)
        if (ev.type === 'text' || ev.type === 'reasoning' || ev.type === 'activity') timer ??= setTimeout(flush, STREAM_BATCH_MS)
        else flush()
      })
      flush()
      // closed before the answer was done: the connection was cut
      if (!finished && target.current) throw new Error('the stream ended early')
    } catch (e) {
      if (e instanceof ApiError) setError(e.message)
      else {
        brokeOff.current = true
        reconnectTries.current = 0
        setError(`The connection broke off (${e instanceof Error ? e.message : e}); reconnecting…`)
        scheduleReconnect(1000)
      }
    } finally {
      flush()
      if (target.current) following.current.delete(target.current)
      setStreamingId(null)
      setStarting(false)
    }
    return accepted
  }

  function follow(messageId: string) {
    if (following.current.has(messageId)) return
    following.current.add(messageId)
    run(`/messages/${messageId}/stream`, undefined, messageId)
  }

  function scheduleReconnect(ms: number) {
    if (reconnectTimer.current) clearTimeout(reconnectTimer.current)
    reconnectTimer.current = setTimeout(() => {
      reconnectTimer.current = null
      reconnectRef.current()
    }, ms)
  }

  /** The shown chat from the server again (what changed since it was last loaded). */
  const loadAgain = (chatId: string) => fetchChat(chatId, Object.values(messagesRef.current), syncedAt.current)

  /** Puts a chat loaded again into the page; answers being read right now keep their own state. */
  function takeIn(d: ChatData) {
    // (decided now: `follow` adds the answers it reads before the update runs)
    const was = messagesRef.current
    const skipped = d.messages.some((m) => following.current.has(m.id) && was[m.id] !== m)
    const changed = d.messages.filter((m) => !following.current.has(m.id) && was[m.id] !== m)
    if (changed.length) setMessages((ms) => ({ ...ms, ...Object.fromEntries(changed.map((m) => [m.id, m])) }))
    // what was left out has to be sent again, should its stream not bring it
    if (!skipped) syncedAt.current = d.syncedAt
  }

  async function reconnect() {
    const chatId = shownId.current
    if (!brokeOff.current || !chatId) return
    // in the background or offline: the page's `visibilitychange` / `online` tries again
    if (document.visibilityState !== 'visible' || !navigator.onLine) return
    try {
      const d = await loadAgain(chatId)
      if (shownId.current !== chatId) return
      brokeOff.current = false
      setError(null)
      // answers being read right now keep their own state
      takeIn(d)
      setLeafId(d.chat.leafId)
      for (const live of d.live) follow(live)
    } catch (e) {
      if (e instanceof ApiError && e.status < 500) {
        brokeOff.current = false
        return setError(e.message)
      }
      reconnectTries.current += 1
      scheduleReconnect(Math.min(30_000, 1000 * 2 ** reconnectTries.current))
    }
  }
  const reconnectRef = useRef(reconnect)
  reconnectRef.current = reconnect

  useEffect(() => {
    const wake = () => {
      if (!brokeOff.current || document.visibilityState !== 'visible') return
      reconnectTries.current = 0
      scheduleReconnect(300)
    }
    document.addEventListener('visibilitychange', wake)
    window.addEventListener('online', wake)
    window.addEventListener('focus', wake)
    window.addEventListener('pageshow', wake)
    return () => {
      document.removeEventListener('visibilitychange', wake)
      window.removeEventListener('online', wake)
      window.removeEventListener('focus', wake)
      window.removeEventListener('pageshow', wake)
      if (reconnectTimer.current) clearTimeout(reconnectTimer.current)
    }
  }, []) // eslint-disable-line react-hooks/exhaustive-deps

  // another chat: what broke off in the previous one is not reconnected
  useEffect(() => {
    brokeOff.current = false
    setGivenBack(null)
  }, [id])

  // a message the server didn't get (the connection broke, an error): back in the message box,
  // to be copied or sent again
  const [givenBack, setGivenBack] = useState<Queued | null>(null)
  function giveBack(text: string, files: AttachmentIn[]) {
    if (!text.trim() && !files.length) return
    setGivenBack((r) => (r ? { text: [r.text, text].filter((t) => t.trim()).join('\n\n'), files: [...r.files, ...files] } : { text, files }))
    setError((e) => `${e ?? 'The message could not be sent.'} Your message is back in the message box.`)
  }

  /** `keep`: a message the person typed, given back if the server doesn't get it */
  async function send(content: string, parentId: string | null, files: AttachmentIn[] = [], keep = true) {
    if (!model) {
      setError('No model is available to you yet. Ask an administrator to connect one.')
      if (keep) giveBack(content, files)
      return
    }
    const attachments = files.map(({ name, mediaType, data }) => ({ name, mediaType, data }))
    const body = { content, parentId, attachments, modelId: model.id, webSearch: webSearch && model.webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort: effortShown ? effort : null }
    if (!id) {
      try {
        const chat = await api.post<Chat>('/chats', { modelId: model.id, systemPrompt: systemPrompt || null, projectId, settings: { webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort, ...(cloudEnv ? { cloudEnv } : {}) } })
        qc.invalidateQueries({ queryKey: ['chats'] })
        pendingFiles = files
        navigate(`/c/${chat.id}`, { state: { pending: { content, modelId: model.id, webSearch: body.webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort: body.effort } satisfies Pending } })
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e))
        if (keep) giveBack(content, files)
      }
      return
    }
    if (!(await run(`/chats/${id}/messages`, body)) && keep) giveBack(content, files)
  }

  // a message typed on the start page, sent once the chat exists
  useEffect(() => {
    const pending = (location.state as { pending?: Pending } | null)?.pending
    if (!id || !pending || !data.data || loadedFor.current !== id) return
    navigate(location.pathname, { replace: true, state: null })
    const files = pendingFiles
    const attachments = files.map(({ name, mediaType, data }) => ({ name, mediaType, data }))
    pendingFiles = []
    run(`/chats/${id}/messages`, { ...pending, parentId: null, attachments }).then((ok) => ok || giveBack(pending.content, files))
  }, [id, data.data, location.state]) // eslint-disable-line react-hooks/exhaustive-deps

  async function regenerate(assistant: Message) {
    if (!id || !assistant.parentId) return
    await run(`/chats/${id}/regenerate`, { messageId: assistant.parentId, modelId: model?.id, webSearch: webSearch && model?.webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort: effortShown ? effort : null })
  }

  function stop() {
    // what was queued waits until the person sends it (the server holds it too)
    if (queued.length) setHeld('stopped')
    // stopping by hand ends /continue too
    if (continueActive) setContinue(null).then(() => setNotice({ text: 'Stopped; /continue is off' }), () => {})
    const live = streamingId ?? (lastAssistant?.status === 'streaming' ? lastAssistant.id : null)
    if (live) api.post(`/messages/${live}/stop`).catch(() => {})
  }

  // the branch being shown: root → leaf
  const path = useMemo(() => {
    const out: Message[] = []
    let cur = leafId ? messages[leafId] : undefined
    const seen = new Set<string>()
    while (cur && !seen.has(cur.id)) {
      seen.add(cur.id)
      out.unshift(cur)
      cur = cur.parentId ? messages[cur.parentId] : undefined
    }
    return out
  }, [messages, leafId])
  // the files written or edited on the shown branch, for the side panel (opened or not as last time)
  const changedFiles = useMemo(() => fileChanges(path), [path])
  const [changesOpen, setChangesOpen] = useState(() => localStorage.getItem('agora.changesPanel') === '1')
  const toggleChanges = (open: boolean) => {
    setChangesOpen(open)
    localStorage.setItem('agora.changesPanel', open ? '1' : '0')
  }
  // a new chat shows its project choice in the middle of the page (where there are projects to choose)
  const projectHero = !id && path.length === 0 && (projects.data?.length ?? 0) > 0

  const children = useMemo(() => {
    const map: Record<string, Message[]> = {}
    for (const m of Object.values(messages)) (map[m.parentId ?? 'root'] ??= []).push(m)
    for (const k in map) map[k]!.sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id))
    return map
  }, [messages])

  function switchBranch(to: Message) {
    // follow the newest answers down from the chosen message
    let cur = to
    for (;;) {
      const kids = children[cur.id]
      if (!kids?.length) break
      cur = kids[kids.length - 1]!
    }
    setLeafId(cur.id)
    if (id) api.patch(`/chats/${id}`, { leafId: cur.id }).catch(() => {})
  }

  // keep the newest text in view while it streams, unless the reader scrolled up
  useLayoutEffect(() => {
    const el = threadRef.current
    if (el && stick.current) el.scrollTop = el.scrollHeight
  }, [path])

  // a long chat shows its newest messages; earlier ones on request (starting at a message of the person)
  let hidden = Math.max(0, path.length - shownCount)
  while (hidden > 0 && path[hidden]?.role !== 'user') hidden--
  const shown = hidden ? path.slice(hidden) : path
  // showing earlier messages keeps what is on screen where it was
  const keepBottom = useRef<number | null>(null)
  const showEarlier = () => {
    const el = threadRef.current
    if (el) keepBottom.current = el.scrollHeight - el.scrollTop
    setShownCount(path.length - hidden + SHOWN_STEP)
  }
  useLayoutEffect(() => {
    const el = threadRef.current
    if (el && keepBottom.current !== null) el.scrollTop = el.scrollHeight - keepBottom.current
    keepBottom.current = null
  }, [shownCount])

  // The reading position: the first message in view and where it stands. Noted while reading, and put
  // back when the page returns from the background: a phone may have laid the page out anew by then
  // (other viewport height, messages off screen measured again) or reloaded it altogether.
  const leafRef = useRef(leafId)
  leafRef.current = leafId
  const posTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  /** set while a position is being put back: scrolling in that time is not the reader's */
  const holding = useRef<ReadPos | null>(null)
  function readPos(): ReadPos | null {
    const el = threadRef.current
    if (!el || loadedFor.current !== id) return null
    if (stick.current) return { leaf: leafRef.current, at: null }
    const top = el.getBoundingClientRect().top
    for (const msg of el.querySelectorAll<HTMLElement>('[data-mid]')) {
      const r = msg.getBoundingClientRect()
      if (r.bottom > top) return { leaf: leafRef.current, at: { id: msg.dataset.mid!, top: r.top - top } }
    }
    return null
  }
  function notePos() {
    if (posTimer.current) clearTimeout(posTimer.current)
    posTimer.current = null
    const pos = holding.current ?? readPos()
    if (id && pos) savePos(id, pos)
    return pos
  }
  function scrollToPos(at: ReadPos['at']) {
    const el = threadRef.current
    if (!el) return false
    if (!at) {
      el.scrollTop = el.scrollHeight
      return true
    }
    const msg = el.querySelector<HTMLElement>(`[data-mid="${CSS.escape(at.id)}"]`)
    if (!msg) return false
    el.scrollTop += msg.getBoundingClientRect().top - el.getBoundingClientRect().top - at.top
    return true
  }
  /** Scrolls to a position, and again once the messages around it are laid out. */
  function putBack(pos: ReadPos) {
    if (!scrollToPos(pos.at)) return
    holding.current = pos
    stick.current = !pos.at
    const again = () => holding.current === pos && scrollToPos(pos.at)
    requestAnimationFrame(() => requestAnimationFrame(again))
    setTimeout(() => {
      again()
      if (holding.current === pos) holding.current = null
    }, 350)
  }
  const posFns = useRef({ notePos, putBack })
  posFns.current = { notePos, putBack }
  // after a reload: once the message read last is on the page
  useLayoutEffect(() => {
    const at = restore.current
    if (!at || !threadRef.current?.querySelector(`[data-mid="${CSS.escape(at.id)}"]`)) return
    restore.current = null
    putBack({ leaf: leafRef.current, at })
  }, [path, shownCount]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    let left: ReadPos | null = null
    const leave = () => {
      if (document.visibilityState === 'hidden') left = posFns.current.notePos()
    }
    const back = () => {
      if (document.visibilityState !== 'visible' || !left) return
      const pos = left
      left = null
      posFns.current.putBack(pos)
    }
    const pagehide = () => void posFns.current.notePos()
    document.addEventListener('visibilitychange', leave)
    document.addEventListener('visibilitychange', back)
    window.addEventListener('pageshow', back)
    window.addEventListener('pagehide', pagehide)
    return () => {
      document.removeEventListener('visibilitychange', leave)
      document.removeEventListener('visibilitychange', back)
      window.removeEventListener('pageshow', back)
      window.removeEventListener('pagehide', pagehide)
      posFns.current.notePos()
    }
  }, [])
  // the thread got another height (the phone's address bar, the keyboard, a growing composer): its end stays in view
  useEffect(() => {
    const el = threadRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    let height = el.clientHeight
    const ro = new ResizeObserver(() => {
      if (el.clientHeight === height) return
      height = el.clientHeight
      if (stick.current) el.scrollTop = el.scrollHeight
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [id, path.length > 0]) // eslint-disable-line react-hooks/exhaustive-deps

  // the same functions for every render, so messages that didn't change aren't drawn again
  const latest = useRef({ switchBranch, send, regenerate })
  latest.current = { switchBranch, send, regenerate }
  const onSwitch = useCallback((m: Message) => latest.current.switchBranch(m), [])
  const onEdit = useCallback((m: Message, text: string) => {
    stick.current = true
    latest.current.send(text, m.parentId)
  }, [])
  const onRegenerate = useCallback((m: Message) => {
    stick.current = true
    latest.current.regenerate(m)
  }, [])

  const lastAssistant = [...path].reverse().find((m) => m.role === 'assistant')
  const busy = !!streamingId || starting || lastAssistant?.status === 'streaming'
  const lastId = path[path.length - 1]?.id ?? null

  const continueUntil = continueFor && continueFor.chat === id ? continueFor.until : null
  const continueActive = !!continueUntil && Date.parse(continueUntil) > now
  async function setContinue(until: string | null) {
    if (!id) return
    await api.patch(`/chats/${id}`, { settings: { continueUntil: until } })
    setContinueFor(until ? { chat: id, until } : null)
  }
  const schedule = scheduleFor && scheduleFor.chat === id ? scheduleFor.s : null
  async function setSchedule(text: string | null) {
    if (!id) return
    if (text === null) {
      await api.del(`/chats/${id}/schedule`)
      setScheduleFor(null)
    } else {
      const s = await api.put<ScheduleInfo>(`/chats/${id}/schedule`, { text, tz: timeZone() })
      setScheduleFor({ chat: id, s })
    }
    qc.invalidateQueries({ queryKey: ['chats'] })
  }
  const removeSchedule = async () => {
    if (!schedule || !confirm(`Stop sending “${clip(schedule.prompt, 80)}” ${schedule.label}? The chat stays.`)) return false
    await setSchedule(null)
    return true
  }
  useEffect(() => {
    if (!continueUntil) return
    const t = setInterval(() => setNow(Date.now()), 15_000)
    return () => clearInterval(t)
  }, [continueUntil])
  /** Loads the chat again and follows what the server started in it (`/continue`, a schedule, the queue). */
  async function pickUp() {
    const chatId = id
    if (!chatId) return
    const d = await loadAgain(chatId)
    if (shownId.current !== chatId) return
    const c = d.chat
    setContinueFor(c.settings.continueUntil ? { chat: c.id, until: c.settings.continueUntil } : null)
    setScheduleFor(c.settings.schedule ? { chat: c.id, s: c.settings.schedule } : null)
    setQueue(d.queue)
    // (an answer it started may be done already)
    if (!d.live.length && c.leafId === leafRef.current) return
    takeIn(d)
    setLeafId(c.leafId)
    stick.current = true
    for (const live of d.live) follow(live)
  }
  // with /continue on, the server sends "continue" when an answer ends, with a schedule its prompt,
  // and what was queued: follow what it starts (a schedule's runs are rarer: checked less often)
  // (the queue goes out as soon as the answer is stored, while its stream may still bring the title)
  const queueGoes = queued.length > 0 && !held && !starting && lastAssistant?.status !== 'streaming'
  const poll = queueGoes || ((continueActive || !!schedule) && !busy)
  useEffect(() => {
    if (!poll || !id) return
    const t = setInterval(() => pickUp().catch(() => {}), queueGoes ? 1000 : continueActive ? 4000 : 20_000)
    return () => clearInterval(t)
  }, [poll, queueGoes, continueActive, id]) // eslint-disable-line react-hooks/exhaustive-deps

  // the queue is kept by the server, which sends it (as one message) when the answer is done
  const queueChanged = (r: QueueChange) => {
    setQueue(r.queue)
    if (r.started) {
      stick.current = true
      pickUp().catch(() => {})
    }
  }
  const queueFailed = (e: unknown) => setError(e instanceof Error ? e.message : String(e))
  /** `now`: send what waits at once (it was held) */
  function enqueue(text: string, files: AttachmentIn[], now = false) {
    if (!id) return
    const attachments = files.map(({ name, mediaType, data }) => ({ name, mediaType, data }))
    const body = { content: text, attachments, modelId: model?.id, webSearch: webSearch && !!model?.webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort: effortShown ? effort : null, send: now }
    api.post<QueueChange>(`/chats/${id}/queue`, body).then(queueChanged, (e) => {
      queueFailed(e)
      giveBack(text, files)
    })
  }
  const sendQueued = () => id && api.post<QueueChange>(`/chats/${id}/queue/send`).then(queueChanged, queueFailed)
  const unqueue = (item: QueuedItem) => id && api.del<QueueChange>(`/chats/${id}/queue/${item.id}`).then(queueChanged, queueFailed)

  // the chat as it is when the person leaves it (or an answer ends) opens at once next time
  const keepRef = useRef<() => void>(() => {})
  keepRef.current = () => {
    const row = chatRow.current
    if (!id || !userId || !row || loadedFor.current !== id || !Object.keys(messages).length) return
    keepChat(userId, { chat: { ...row.chat, title, leafId }, project: row.project, parent: row.parent, messages: Object.values(messages), live: [], syncedAt: syncedAt.current })
  }
  useEffect(() => {
    if (!busy) keepRef.current()
  }, [busy])
  useEffect(() => () => keepRef.current(), [])

  // kept with the chat, so that it holds after a reload and for answers without a browser (/schedule)
  const chooseEffort = (e: string | null) => {
    setEffort(e)
    if (id) api.patch(`/chats/${id}`, { settings: { effort: e } }).catch((x) => setError(x instanceof Error ? x.message : String(x)))
  }
  const newChat = () => {
    const carry: Carry = { modelId: model?.id ?? null, webSearch, knowledge, mcp: mcpOn, cloud: cloudOn, effort }
    navigate(projectId ? `/?project=${projectId}` : '/', { state: { carry } })
  }
  const findModel = (q: string) => {
    const s = q.trim().toLowerCase()
    return modelList.find((m) => m.name.toLowerCase() === s || m.model.toLowerCase() === s) ?? modelList.find((m) => m.name.toLowerCase().includes(s) || m.model.toLowerCase().includes(s))
  }
  const commands: Command[] = [
    { name: 'clear', description: 'Start a new chat (same project, model and settings)', run: () => newChat() },
    { name: 'new', description: 'The same as /clear', run: () => newChat() },
    {
      name: 'model',
      hint: '<name>',
      description: `Switch the model (now ${model?.name ?? 'none'})`,
      options: modelList.map((m) => ({ value: m.name, label: m.name, sub: m.description || m.provider })),
      run: (arg) => {
        if (!arg.trim()) return { error: `Give a model: ${modelList.map((m) => m.name).join(', ')}` }
        const m = findModel(arg)
        if (!m) return { error: `No model matches "${arg.trim()}"` }
        setModelId(m.id)
        if (id) api.patch(`/chats/${id}`, { modelId: m.id }).catch(() => {})
        return { ok: `Model: ${m.name}` }
      },
    },
    ...(effortShown
      ? [{
          name: 'effort',
          hint: '<level>',
          description: `How hard the model thinks (now ${effort ?? model?.effort ?? 'default'})`,
          options: ['default', ...EFFORTS].map((e) => ({ value: e, label: e })),
          run: (arg: string) => {
            const e = arg.trim().toLowerCase()
            if (!e) return { ok: `Effort: ${effort ?? model?.effort ?? 'default'}` }
            if (e !== 'default' && !EFFORTS.includes(e)) return { error: `Effort is one of: default, ${EFFORTS.join(', ')}` }
            chooseEffort(e === 'default' ? null : e)
            return { ok: `Effort: ${e}` }
          },
        }]
      : []),
    ...(cloudAvailable
      ? [{
          name: 'server',
          hint: '[on|off]',
          description: 'Work in your cloud environment (Server)',
          options: [{ value: 'on', label: 'on' }, { value: 'off', label: 'off' }],
          run: (arg: string) => {
            const b = onOff(arg, cloudOn)
            if (b === null) return { error: 'on or off' }
            if (b && !model?.tools) return { error: `${model?.name ?? 'This model'} can't use tools` }
            setCloudOn(b)
            return { ok: `Server ${b ? 'on' : 'off'}` }
          },
        }]
      : []),
    {
      name: 'web',
      hint: '[on|off]',
      description: 'Let the model search the web',
      options: [{ value: 'on', label: 'on' }, { value: 'off', label: 'off' }],
      run: (arg) => {
        const b = onOff(arg, webSearch)
        if (b === null) return { error: 'on or off' }
        if (b && !model?.webSearch) return { error: `${model?.name ?? 'This model'} can't search the web` }
        setWebSearch(b)
        return { ok: `Web search ${b ? 'on' : 'off'}` }
      },
    },
    {
      name: 'project',
      hint: '<name|none>',
      description: id ? 'Move this chat to a project' : 'Start the chat in a project',
      options: [{ value: 'none', label: 'none', sub: 'no project' }, ...(projects.data ?? []).map((p) => ({ value: p.name, label: p.name }))],
      run: (arg) => {
        const q = arg.trim().toLowerCase()
        if (!q) return { error: 'Give a project, or none' }
        if (q === 'none') {
          pickProject(null)
          return { ok: 'No project' }
        }
        const list = projects.data ?? []
        const p = list.find((x) => x.name.toLowerCase() === q) ?? list.find((x) => x.name.toLowerCase().includes(q))
        if (!p) return { error: `No project matches "${arg.trim()}"` }
        pickProject(p.id)
        return { ok: `Project: ${p.name}` }
      },
    },
    ...(id
      ? [
          {
            name: 'rename',
            hint: '<title>',
            description: 'Give the chat a title',
            run: async (arg: string) => {
              const t = arg.trim()
              if (!t) return { error: 'Give a title' }
              await api.patch(`/chats/${id}`, { title: t })
              setTitle(t)
              qc.invalidateQueries({ queryKey: ['chats'] })
              return { ok: 'Renamed' }
            },
          },
          {
            name: 'retry',
            description: 'Write the last answer again',
            run: () => {
              if (busy) return { error: 'Wait for the answer, or stop it first' }
              const last = path[path.length - 1]
              if (!last || last.role !== 'assistant') return { error: 'There is no answer to write again' }
              stick.current = true
              regenerate(last)
            },
          },
          {
            name: 'continue',
            hint: '<5h|60m|off>',
            description: continueActive ? `Sends "continue" whenever the answer stops (until ${clock(continueUntil!)})` : 'Sends "continue" whenever the answer stops, for a while',
            options: [
              { value: '30m', label: '30m' },
              { value: '1h', label: '1h' },
              { value: '5h', label: '5h' },
              { value: 'off', label: 'off' },
            ],
            run: async (arg: string) => {
              const a = arg.trim().toLowerCase()
              if (['off', 'stop', 'no', '0'].includes(a)) {
                if (!continueActive) return { error: '/continue is not on' }
                await setContinue(null)
                return { ok: '/continue is off' }
              }
              if (!a) return continueActive ? { ok: `On until ${clock(continueUntil!)}` } : { error: 'Give a time, e.g. /continue 5h or /continue 60m' }
              const ms = parseDuration(a)
              if (!ms) return { error: 'Give a time up to 48h, e.g. 5h or 60m' }
              const until = new Date(Date.now() + ms).toISOString()
              await setContinue(until)
              setNow(Date.now())
              // the answer already ended: go on at once
              const last = path[path.length - 1]
              if (!busy && last?.role === 'assistant') {
                stick.current = true
                send('continue', last.id, [], false)
              }
              return { ok: `Sends "continue" whenever the answer stops, until ${clock(until)}` }
            },
          },
          {
            name: 'copy',
            description: 'Copy the last answer',
            run: async () => {
              const last = [...path].reverse().find((m) => m.role === 'assistant' && m.content)
              if (!last) return { error: 'There is no answer yet' }
              await navigator.clipboard.writeText(last.content)
              return { ok: 'Copied the last answer' }
            },
          },
          {
            name: 'export',
            description: 'Download the chat as Markdown',
            run: () => {
              const md = [`# ${title}`, ...path.map((m) => `## ${m.role === 'user' ? 'You' : m.modelName ?? 'Assistant'}\n\n${m.content}`)].join('\n\n')
              download(`${title.replace(/[\\/:*?"<>|]+/g, ' ').trim() || 'chat'}.md`, md + '\n', 'text/markdown')
              return { ok: 'Downloaded' }
            },
          },
        ]
      : []),
    {
      name: 'schedule',
      hint: '<when> <prompt>',
      description: schedule ? `Sends “${clip(schedule.prompt, 40)}” ${schedule.label}` : 'Sends a prompt in this chat again and again, e.g. daily 08:00 …',
      options: [
        { value: 'daily 08:00', label: 'daily 08:00', sub: 'every day at a time (yours: ' + timeZone() + ')', fill: true },
        { value: 'weekdays 08:00', label: 'weekdays 08:00', sub: 'Monday to Friday', fill: true },
        { value: 'mon,thu 09:30', label: 'mon,thu 09:30', sub: 'on some days of the week', fill: true },
        { value: 'every 1h', label: 'every 1h', sub: 'or every 30m, every 2d', fill: true },
        ...(schedule
          ? [
              { value: 'run', label: 'run', sub: 'send its prompt now, once' },
              { value: 'off', label: 'off', sub: `stop ${schedule.label}` },
            ]
          : []),
      ],
      run: async (arg: string) => {
        const a = arg.trim()
        const word = a.toLowerCase()
        if (!a) return schedule ? { ok: `${schedule.label}, next ${clock(schedule.next)}: “${clip(schedule.prompt, 60)}”` } : { error: 'Say when and what, e.g. /schedule daily 08:00 Summarize the news' }
        if (['off', 'stop', 'remove', 'delete', 'no'].includes(word)) {
          if (!schedule) return { error: 'This chat has no schedule' }
          return (await removeSchedule()) ? { ok: 'The schedule is removed' } : undefined
        }
        if (word === 'run' || word === 'now') {
          if (!schedule) return { error: 'This chat has no schedule' }
          if (busy) return { error: 'Wait for the answer, or stop it first' }
          stick.current = true
          send(schedule.prompt, lastId, [], false)
          return
        }
        if (!id) {
          // a new chat: made now, with what was chosen for it, and named after its task
          if (!model) return { error: 'No model is available to you yet' }
          const chat = await api.post<Chat>('/chats', { modelId: model.id, systemPrompt: systemPrompt || null, projectId, settings: { webSearch, knowledge: useKnowledge, mcp: useMcp, cloud: useCloud, effort, ...(cloudEnv ? { cloudEnv } : {}) } })
          try {
            const s = await api.put<ScheduleInfo>(`/chats/${chat.id}/schedule`, { text: a, tz: timeZone() })
            await api.patch(`/chats/${chat.id}`, { title: clip(s.prompt, 60) })
            qc.invalidateQueries({ queryKey: ['chats'] })
            navigate(`/c/${chat.id}`)
            return { ok: `Scheduled ${s.label}; next ${clock(s.next)}` }
          } catch (e) {
            await api.del(`/chats/${chat.id}`).catch(() => {})
            throw e
          }
        }
        if (schedule && !confirm(`Replace the schedule ${schedule.label} (“${clip(schedule.prompt, 60)}”)?`)) return
        await setSchedule(a)
        return { ok: 'Scheduled; the next run is shown above the message box' }
      },
    },
    { name: 'stop', description: 'Stop the answer being written', run: () => (busy ? stop() : { error: 'Nothing is being written' }) },
    ...(me.allowUserSystemPrompt ? [{ name: 'instructions', description: "The chat's own instructions", run: () => setShowSettings(true) }] : []),
  ]
  const runCommand = async (c: Command, arg: string) => {
    try {
      const r = await c.run(arg)
      if (r?.error) setNotice({ text: r.error, error: true })
      else if (r?.ok) setNotice({ text: r.ok })
    } catch (e) {
      setNotice({ text: e instanceof Error ? e.message : String(e), error: true })
    }
  }

  if (id && data.isError) {
    return <div className="empty-state"><div className="inner"><h1>Chat not found</h1><p className="muted">It may have been deleted.</p></div></div>
  }

  // a sub-agent's chat says whose it is
  const shownChat = data.data?.chat.id === id ? data.data : cached?.chat.id === id ? cached : null
  const agentOf = id && shownChat?.parent ? { parent: shownChat.parent, agent: shownChat.chat.agent } : null

  return (
    <>
      <header className="chat-header">
        {/* a new chat picks its project in the middle of the page (below) */}
        {!projectHero && <ProjectMenu projects={projects.data ?? []} current={projectId} currentName={projectName} onPick={pickProject} />}
        <div className="grow chat-title" title={title}>{id ? title : ''}</div>
        <CloudMenu projectId={projectId} wanted={[cloudEnv, project?.myEnvId, project?.envId]} onChoose={chooseEnv} />
        <ModelPicker models={modelList} value={model} align="right" onChange={(m) => {
          setModelId(m.id)
          if (id) api.patch(`/chats/${id}`, { modelId: m.id }).catch(() => {})
        }} />
        {changedFiles.size > 0 && (
          <button
            className={`icon-btn changes-btn${changesOpen ? ' on' : ''}`}
            title={changesOpen ? 'Hide the file changes' : 'Show the file changes of this chat'}
            aria-label="File changes"
            aria-pressed={changesOpen}
            onClick={() => toggleChanges(!changesOpen)}
          >
            <FileDiff size={16} />
            {changedFiles.size}
          </button>
        )}
        {me.allowUserSystemPrompt && (
          <button className={`icon-btn`} title="Chat instructions" aria-label="Chat instructions" onClick={() => setShowSettings(true)}>
            <SlidersHorizontal size={17} />
          </button>
        )}
      </header>
      {agentOf && (
        <div className="agent-banner">
          <Bot size={14} />
          <span>
            Sub-agent of <Link to={`/c/${agentOf.parent.id}`}>{agentOf.parent.title || 'a chat'}</Link>
            {agentOf.agent?.worktree && (
              <>
                {' '}· worktree <code>{agentOf.agent.worktree}</code>
                {agentOf.agent.branch && <> on branch <code>{agentOf.agent.branch}</code></>}
              </>
            )}
            {agentOf.agent?.background && !agentOf.agent.reported && ' · reports back when it is done'}
          </span>
        </div>
      )}
      {path.length === 0 && !id ? (
        <div className="empty-state">
          <div className="inner">
            <h1 style={projectHero || projectName ? { marginBottom: 12 } : undefined}>How can I help, {me.user!.name.split(' ')[0]}?</h1>
            {projectHero ? (
              <div className="project-hero">
                <ProjectMenu projects={projects.data ?? []} current={projectId} currentName={projectName} onPick={pickProject} hero />
                <RecentProjects projects={projects.data ?? []} current={projectId} onPick={pickProject} />
                <p className="muted">
                  {projectName ? (
                    <>Its <Link to={`/projects/${projectId}`}>instructions and files</Link> go with every answer.</>
                  ) : (
                    'A project gives the chat its instructions, files and repository.'
                  )}
                </p>
              </div>
            ) : (
              projectName && <p className="muted" style={{ margin: '0 0 18px' }}>A new chat in the project <Link to={`/projects/${projectId}`}>{projectName}</Link>, with its instructions and files.</p>
            )}
            <Composer
              me={me}
              model={model}
              webSearch={webSearch}
              setWebSearch={setWebSearch}
              sources={sources.map((c) => c.name)}
              knowledge={useKnowledge}
              setKnowledge={(b) => setKnowledge(b)}
              servers={servers.map((s) => s.name)}
              mcp={useMcp}
              setMcp={(b) => setMcpOn(b)}
              cloudAvailable={cloudAvailable}
              cloud={useCloud}
              setCloud={setCloudOn}
              effort={effort}
              setEffort={chooseEffort}
              effortShown={!!effortShown}
              busy={busy}
              onSend={(t, f) => send(t, null, f)}
              onStop={stop}
              autoFocus
              commands={commands}
              onCommand={runCommand}
              notice={notice}
              restore={givenBack}
              onRestored={() => setGivenBack(null)}
            />
            {error && <div className="banner error" style={{ marginTop: 16 }}>{error}</div>}
            {modelList.length === 0 && models.isSuccess && (
              <div className="banner" style={{ marginTop: 16 }}>No models are available to you yet. An administrator connects them under Administration → Models.</div>
            )}
          </div>
        </div>
      ) : (
        <>
          {refreshing && <div className="thread-refreshing" role="progressbar" aria-label="Loading the chat" />}
          <div
            className="thread"
            ref={threadRef}
            onScroll={(e) => {
              const el = e.currentTarget
              if (holding.current) return
              stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80
              posTimer.current ??= setTimeout(notePos, 250)
            }}
          >
            <div className="thread-inner">
              {hidden > 0 && (
                <div className="earlier">
                  <button className="btn small" onClick={showEarlier}>
                    <ChevronUp size={14} /> Show earlier messages ({num(hidden)} hidden)
                  </button>
                </div>
              )}
              {shown.map((m, i) => {
                const siblings = children[m.parentId ?? 'root']?.filter((s) => s.role === m.role) ?? [m]
                const settled = i < shown.length - LIVE_TAIL
                return m.role === 'user' ? (
                  <UserMessage key={m.id} m={m} siblings={siblings} onSwitch={onSwitch} busy={busy || refreshing} onEdit={onEdit} settled={settled} />
                ) : (
                  <AssistantMessage
                    key={m.id}
                    m={m}
                    modelName={modelList.find((x) => x.id === m.modelId)?.name}
                    siblings={siblings}
                    onSwitch={onSwitch}
                    streaming={m.id === streamingId || m.status === 'streaming'}
                    speech={me.speech.output}
                    canRegenerate={!busy && !refreshing && m.id === lastId}
                    onRegenerate={onRegenerate}
                    settled={settled}
                  />
                )
              })}
              {error && <div className="banner error">{error}</div>}
            </div>
          </div>
          <div className="composer-wrap">
            {schedule && (
              <div className="queued" aria-label="/schedule">
                <div className="row" style={{ gap: 8, fontSize: 12.5 }}>
                  <CalendarClock size={13} style={{ color: 'var(--accent-text)', flex: 'none' }} />
                  <span className="faint grow" title={`${schedule.prompt}\n\nTimes in ${schedule.tz}`}>
                    Sends “{clip(schedule.prompt, 80)}” {schedule.label}; next {clock(schedule.next)}.
                    {schedule.lastError && <span style={{ color: 'var(--danger)' }}> Last time: {schedule.lastError}</span>}
                  </span>
                  <button className="btn small" disabled={busy || refreshing} onClick={() => { stick.current = true; send(schedule.prompt, lastId, [], false) }}>Run now</button>
                  <button className="btn small" onClick={() => removeSchedule().catch((e) => setError(e instanceof Error ? e.message : String(e)))}>Remove</button>
                </div>
              </div>
            )}
            {continueActive && (
              <div className="queued" aria-label="/continue">
                <div className="row" style={{ gap: 8, fontSize: 12.5 }}>
                  <RefreshCw size={13} className="faint" />
                  <span className="faint grow">Sends “continue” whenever the answer stops, until {clock(continueUntil!)}.</span>
                  <button className="btn small" onClick={() => setContinue(null).catch((e) => setError(e instanceof Error ? e.message : String(e)))}>Turn off</button>
                </div>
              </div>
            )}
            <Composer
              me={me}
              model={model}
              webSearch={webSearch}
              setWebSearch={setWebSearch}
              sources={sources.map((c) => c.name)}
              knowledge={useKnowledge}
              setKnowledge={(b) => setKnowledge(b)}
              servers={servers.map((s) => s.name)}
              mcp={useMcp}
              setMcp={(b) => setMcpOn(b)}
              cloudAvailable={cloudAvailable}
              cloud={useCloud}
              setCloud={setCloudOn}
              effort={effort}
              setEffort={chooseEffort}
              effortShown={!!effortShown}
              busy={busy}
              onSend={(t, f) => {
                // (the copy kept here may be behind the server: sent once the chat has loaded)
                if (busy || refreshing) return enqueue(t, f)
                if (queued.length) return enqueue(t, f, true)
                stick.current = true
                send(t, lastId, f)
              }}
              onStop={stop}
              commands={commands}
              onCommand={runCommand}
              notice={notice}
              queued={queued}
              held={held}
              onUnqueue={(i) => queued[i] && unqueue(queued[i])}
              onSendQueued={() => sendQueued()}
              restore={givenBack}
              onRestored={() => setGivenBack(null)}
            />
          </div>
        </>
      )}
      {changesOpen && changedFiles.size > 0 && <ChangesPanel files={changedFiles} onClose={() => toggleChanges(false)} />}
      {showSettings && (
        <ChatSettings
          initial={systemPrompt}
          onClose={() => setShowSettings(false)}
          onSave={(s) => {
            setSystemPrompt(s)
            if (id) api.patch(`/chats/${id}`, { systemPrompt: s }).catch(() => {})
            setShowSettings(false)
          }}
        />
      )}
    </>
  )
}

function ModelPicker({ models, value, onChange, align }: { models: ModelInfo[]; value?: ModelInfo; onChange: (m: ModelInfo) => void; align?: 'right' }) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const close = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', close)
    return () => window.removeEventListener('mousedown', close)
  }, [open])
  return (
    <div className="model-picker" ref={ref}>
      <button className="btn ghost" onClick={() => setOpen(!open)} aria-haspopup="listbox" aria-expanded={open} title={`Model: ${value?.name ?? 'none'}`}>
        {/* phones: the icon only (the name is in the tooltip and the menu) */}
        <Bot size={16} className="show-narrow" />
        <span className="hide-narrow">{value?.name ?? 'No model'}</span> <ChevronDown size={15} />
      </button>
      {open && (
        <div className={`menu${align === 'right' ? ' right' : ''}`} role="listbox">
          {models.map((m) => (
            <button
              key={m.id}
              role="option"
              aria-selected={m.id === value?.id}
              className={`menu-item${m.id === value?.id ? ' selected' : ''}`}
              onClick={() => {
                onChange(m)
                setOpen(false)
              }}
            >
              <div className="grow">
                <div style={{ fontWeight: 600 }}>{m.name}</div>
                <div className="sub">
                  {m.description || m.provider}
                  {m.inputPrice > 0 && ` · ${usd(m.inputPrice, 2)} / ${usd(m.outputPrice, 2)} per M tokens`}
                </div>
              </div>
              <div className="row" style={{ gap: 4 }}>
                {m.webSearch && <span className="badge" title="Can search the web"><Globe size={12} /></span>}
                {m.reasoning && <span className="badge" title="Thinks before answering"><Brain size={12} /></span>}
              </div>
            </button>
          ))}
          {models.length === 0 && <div className="empty">No models available.</div>}
        </div>
      )}
    </div>
  )
}

function Composer(props: {
  me: Me
  model?: ModelInfo
  webSearch: boolean
  setWebSearch: (b: boolean) => void
  sources: string[]
  knowledge: boolean
  setKnowledge: (b: boolean) => void
  servers: string[]
  mcp: boolean
  setMcp: (b: boolean) => void
  cloudAvailable: boolean
  cloud: boolean
  setCloud: (b: boolean) => void
  effort: string | null
  setEffort: (e: string | null) => void
  effortShown: boolean
  busy: boolean
  onSend: (text: string, files: AttachmentIn[]) => void
  onStop: () => void
  autoFocus?: boolean
  commands: Command[]
  onCommand: (c: Command, arg: string) => void
  notice: { text: string; error?: boolean } | null
  /** messages waiting for the answer to end; held: it was stopped, they wait for the person */
  queued?: QueuedItem[]
  held?: string | null
  onUnqueue?: (i: number) => void
  onSendQueued?: () => void
  /** a message the server didn't get: put back in the box (before what was typed since) */
  restore?: Queued | null
  onRestored?: () => void
}) {
  const [text, setText] = useState('')
  const [files, setFiles] = useState<AttachmentIn[]>([])
  const { restore, onRestored } = props
  useEffect(() => {
    if (!restore) return
    setText((t) => (t.trim() ? `${restore.text}\n\n${t}` : restore.text))
    setFiles((f) => [...restore.files, ...f].slice(0, 8))
    onRestored?.()
  }, [restore]) // eslint-disable-line react-hooks/exhaustive-deps
  const [fileError, setFileError] = useState<string | null>(null)
  const picker = useRef<HTMLInputElement>(null)
  const sees = !!props.model?.vision
  async function add(list: FileList | File[]) {
    setFileError(null)
    const next = [...files]
    for (const f of Array.from(list)) {
      if (!ATTACHABLE.includes(f.type)) setFileError(`${f.name}: only images (PNG, JPEG, GIF, WebP) and PDFs can be attached`)
      else if (f.size > (f.type === 'application/pdf' ? 20e6 : 5e6)) setFileError(`${f.name} is too large (images up to 5 MB, PDFs up to 20 MB)`)
      else if (next.length >= 8) setFileError('At most 8 files per message')
      else next.push(await readFile(f))
    }
    setFiles(next)
  }
  const ta = useRef<HTMLTextAreaElement>(null)
  useLayoutEffect(() => {
    const el = ta.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 260)}px`
  }, [text])
  const canSearch = !!props.model?.webSearch

  // commands: `/name` (and what follows it) on a line of its own
  const [sel, setSel] = useState(0)
  const [dismissed, setDismissed] = useState<string | null>(null)
  const typed = /^\/([\w-]*)(?: (.*))?$/.exec(text)
  const cmdName = typed?.[1]?.toLowerCase() ?? ''
  const exact = typed ? props.commands.find((c) => c.name === cmdName) : undefined
  const suggestions: { key: string; label: string; hint?: string; sub?: string; complete: string; run?: () => void }[] = !typed || dismissed === text
    ? []
    : typed[2] === undefined
      ? props.commands
          .filter((c) => c.name.startsWith(cmdName))
          .map((c) => ({
            key: c.name,
            label: `/${c.name}`,
            hint: c.hint,
            sub: c.description,
            complete: c.hint ? `/${c.name} ` : `/${c.name}`,
            run: c.hint && !c.hint.startsWith('[') ? undefined : () => runCommand(c, ''),
          }))
      : (exact?.options ?? [])
          .filter((o) => o.label.toLowerCase().includes(typed[2]!.trim().toLowerCase()))
          .map((o) => ({ key: o.value, label: o.label, sub: o.sub, complete: `/${exact!.name} ${o.value}${o.fill ? ' ' : ''}`, run: o.fill ? undefined : () => runCommand(exact!, o.value) }))
  const pick = Math.min(sel, Math.max(0, suggestions.length - 1))
  function runCommand(c: Command, arg: string) {
    props.onCommand(c, arg)
    setText('')
  }
  function submit() {
    if (!text.trim() && files.length === 0) return
    // a command runs here; something like `/etc/hosts …` is a message
    if (typed && !text.includes('\n')) {
      if (exact) return runCommand(exact, typed[2] ?? '')
      if (cmdName) {
        setDismissed(null)
        return props.onCommand({ name: cmdName, description: '', run: () => ({ error: `There is no command /${cmdName}: type / to see them` }) }, '')
      }
    }
    if (!props.model) return
    props.onSend(text, files)
    setText('')
    setFiles([])
  }
  const speech = props.me.speech.input
  const dictation = useDictation(
    speech,
    (said) => {
      const whole = text.trim() ? `${text.replace(/\s+$/, '')} ${said}` : said
      if (inConversation()) {
        if (props.model && !props.busy) {
          props.onSend(whole, files)
          setText('')
          setFiles([])
          conversationTurn('wait')
        } else {
          endConversation()
          setText(whole)
        }
        return
      }
      if (getSpeechPrefs().autoSend && !props.busy && props.model) {
        props.onSend(whole, files)
        setText('')
        setFiles([])
      } else {
        setText(whole)
        ta.current?.focus()
      }
    },
    // silence: listening goes on, until nobody has spoken for long
    () => {
      if (inConversation() && Date.now() - turn.quietSince > QUIET_MS) endConversation('Nobody spoke for a while: the conversation ended.')
    },
  )
  const micProblem = speech === 'off' ? null : dictationProblem(speech)
  // a conversation: listen, send, the answer is read, listen again
  const talk = useConversation()
  const reading = useReading()
  const now = useRef({ busy: props.busy, reading: reading.state, dictating: dictation.state })
  now.current = { busy: props.busy, reading: reading.state, dictating: dictation.state }
  useEffect(() => holdConversation(), [])
  useEffect(() => {
    if (!talk.on || dictation.state !== 'idle') return
    // the microphone failed: the error stays in view
    if (dictation.error) return endConversation()
    if (talk.phase === 'wait' && props.busy) {
      turn.sawBusy = true
      return
    }
    if (props.busy || reading.state !== 'idle') return
    // the answer is finished and read; a message that never got an answer is waited for a while
    const delay = talk.phase === 'wait' && !turn.sawBusy ? Math.max(0, 30_000 - (Date.now() - turn.waitSince)) : 600
    const t = window.setTimeout(() => {
      const n = now.current
      if (!inConversation() || n.busy || n.reading !== 'idle' || n.dictating !== 'idle') return
      conversationTurn('listen')
      dictation.start(true)
    }, delay)
    return () => window.clearTimeout(t)
  }, [talk.on, talk.phase, dictation.state, dictation.error, props.busy, reading.state]) // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div>
      {!!props.queued?.length && (
        <div className="queued" aria-label="Queued messages">
          {props.queued.map((q, i) => (
            <div key={q.id} className="queued-item">
              <span className="grow">{q.text || `${q.files.length} file(s)`}</span>
              <button className="icon-btn" title="Don't send it" aria-label="Don't send it" onClick={() => props.onUnqueue?.(i)}>
                <X size={13} />
              </button>
            </div>
          ))}
          <div className="row" style={{ gap: 8, fontSize: 12.5 }}>
            <span className="faint grow">
              {props.held === 'stopped' ? 'The answer was stopped: these wait for you.' : props.held ? `Not sent (${props.held}): these wait for you.` : props.queued.length === 1 ? 'Sent when the answer is done.' : 'Sent together when the answer is done.'}
            </span>
            {props.held && !props.busy && <button className="btn small" onClick={props.onSendQueued}>Send now</button>}
          </div>
        </div>
      )}
      <div
        className="composer"
        onDragOver={(e) => sees && e.preventDefault()}
        onDrop={(e) => {
          if (!sees || e.dataTransfer.files.length === 0) return
          e.preventDefault()
          add(e.dataTransfer.files)
        }}
      >
        {suggestions.length > 0 && (
          <div className="command-menu" role="listbox" aria-label="Commands">
            {suggestions.map((s, i) => (
              <button
                key={s.key}
                role="option"
                aria-selected={i === pick}
                className={`command-item${i === pick ? ' selected' : ''}`}
                onMouseEnter={() => setSel(i)}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  if (s.run) s.run()
                  else {
                    setText(s.complete)
                    ta.current?.focus()
                  }
                }}
              >
                <span className="cmd">{s.label}</span>
                {s.hint && <span className="faint mono">{s.hint}</span>}
                {s.sub && <span className="sub">{s.sub}</span>}
              </button>
            ))}
          </div>
        )}
        {(files.length > 0 || fileError) && (
          <div className="row" style={{ flexWrap: 'wrap', gap: 6, padding: '6px 8px 0' }}>
            {files.map((f, i) => (
              <span key={i} className="badge" title={f.mediaType}>
                <Paperclip size={12} /> {f.name} · {fileSize(f.size)}
                <button className="icon-btn" style={{ padding: 0, marginLeft: 4 }} aria-label={`Remove ${f.name}`} onClick={() => setFiles(files.filter((_, j) => j !== i))}>
                  <X size={12} />
                </button>
              </span>
            ))}
            {fileError && <span className="error-text" style={{ fontSize: 13 }}>{fileError}</span>}
          </div>
        )}
        <textarea
          ref={ta}
          rows={1}
          value={text}
          autoFocus={props.autoFocus}
          placeholder={props.busy ? 'Queue a message: it is sent when the answer is done' : props.model ? `Message ${props.model.name} (/ for commands)` : 'Message'}
          aria-label="Message"
          aria-autocomplete="list"
          aria-expanded={suggestions.length > 0}
          onChange={(e) => {
            setText(e.target.value)
            setSel(0)
          }}
          onPaste={(e) => {
            const pasted = Array.from(e.clipboardData.files)
            if (sees && pasted.length > 0) {
              e.preventDefault()
              add(pasted)
            }
          }}
          onKeyDown={(e) => {
            if (suggestions.length > 0) {
              if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                e.preventDefault()
                setSel((pick + (e.key === 'ArrowDown' ? 1 : suggestions.length - 1)) % suggestions.length)
                return
              }
              if (e.key === 'Tab') {
                e.preventDefault()
                setText(suggestions[pick]!.complete)
                setSel(0)
                return
              }
              if (e.key === 'Escape') {
                e.preventDefault()
                setDismissed(text)
                return
              }
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault()
                // the highlighted one runs, or is completed when a value has to follow
                const s = suggestions[pick]!
                if (s.run) s.run()
                else {
                  setText(s.complete)
                  setSel(0)
                }
                return
              }
            }
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault()
              submit()
            }
          }}
        />
        {(dictation.state !== 'idle' || dictation.error) && (
          <div className="dictation" role="status">
            {dictation.state === 'recording' && (
              <>
                <span className="rec-dot" /> {talk.on ? 'Your turn: listening…' : 'Listening…'} {Math.floor(dictation.seconds / 60)}:{String(Math.floor(dictation.seconds % 60)).padStart(2, '0')}
                {dictation.heard && <span className="heard">{dictation.heard.length > 90 ? `…${dictation.heard.slice(-90)}` : dictation.heard}</span>}
              </>
            )}
            {dictation.state === 'working' && (
              <>
                <span className="spinner" /> Writing down what you said…
              </>
            )}
            {dictation.state === 'idle' && dictation.error && <span className="error-text">{dictation.error}</span>}
          </div>
        )}
        {dictation.state === 'idle' && !dictation.error && (talk.on || talk.note) && (
          <div className="dictation" role="status">
            {!talk.on ? (
              <span>{talk.note}</span>
            ) : reading.state !== 'idle' ? (
              <>
                <AudioLines size={14} /> Reading the answer; then it's your turn.
              </>
            ) : props.busy || (talk.phase === 'wait' && !turn.sawBusy) ? (
              <>
                <span className="spinner" /> Waiting for the answer…
              </>
            ) : (
              <>
                <AudioLines size={14} /> Conversation
              </>
            )}
          </div>
        )}
        <div className="bar">
          <input
            ref={picker}
            type="file"
            multiple
            hidden
            accept={ATTACHABLE.join(',')}
            onChange={(e) => {
              if (e.target.files) add(e.target.files)
              e.target.value = ''
            }}
          />
          <button
            className="toggle"
            disabled={!sees}
            title={sees ? 'Attach images or PDFs (or drop or paste them)' : "This model can't read images or PDFs"}
            aria-label="Attach"
            onClick={() => picker.current?.click()}
          >
            <Paperclip size={14} /> <span className="label">Attach</span>
          </button>
          <button
            className={`toggle${props.webSearch && canSearch ? ' on' : ''}`}
            disabled={!canSearch}
            title={canSearch ? 'Let the model search the web (searches are logged)' : 'Web search is not available for this model'}
            aria-pressed={props.webSearch && canSearch}
            onClick={() => props.setWebSearch(!props.webSearch)}
          >
            <Globe size={14} /> <span className="label">Web search</span>
          </button>
          {props.sources.length > 0 && (
            <button
              className={`toggle${props.knowledge ? ' on' : ''}`}
              disabled={!props.model?.tools}
              title={`Let the model search ${props.sources.join(', ')} with your permissions`}
              aria-pressed={props.knowledge}
              onClick={() => props.setKnowledge(!props.knowledge)}
            >
              <BookOpen size={14} /> <span className="label">{props.sources.length === 1 ? props.sources[0] : 'Knowledge'}</span>
            </button>
          )}
          {props.servers.length > 0 && (
            <button
              className={`toggle${props.mcp ? ' on' : ''}`}
              disabled={!props.model?.tools}
              title={props.model?.tools ? `Let the model use the tools of ${props.servers.join(', ')} (calls are logged)` : "This model can't use tools"}
              aria-pressed={props.mcp}
              onClick={() => props.setMcp(!props.mcp)}
            >
              <Wrench size={14} /> <span className="label">{props.servers.length === 1 ? props.servers[0] : 'Tools'}</span>
            </button>
          )}
          {props.cloudAvailable && (
            <button
              className={`toggle${props.cloud ? ' on' : ''}`}
              disabled={!props.model?.tools}
              title={
                props.model?.tools
                  ? 'Let the model work on code in your cloud environment: a virtual machine on the server that keeps running when your computer is off'
                  : "This model can't use tools"
              }
              aria-pressed={props.cloud}
              onClick={() => props.setCloud(!props.cloud)}
            >
              <Server size={14} /> <span className="label">Server</span>
            </button>
          )}
          {props.effortShown && (
            <select
              className="toggle"
              value={props.effort ?? ''}
              onChange={(e) => props.setEffort(e.target.value || null)}
              aria-label="How hard the model thinks"
              title="How hard the model thinks (more effort: better answers to hard questions, more tokens)"
            >
              <option value="">Effort: {props.model?.effort ?? 'default'}</option>
              {EFFORTS.map((e) => (
                <option key={e} value={e}>
                  Effort: {e}
                </option>
              ))}
            </select>
          )}
          <div className="grow" />
          {speech !== 'off' && (talk.on || getSpeechPrefs().handsFree) && (
            <button
              className={`mic-btn${talk.on ? ' talking' : ''}`}
              onClick={() => {
                if (talk.on) {
                  endConversation()
                  dictation.cancel()
                  stopReading()
                } else {
                  startConversation()
                  dictation.start(true)
                }
              }}
              disabled={!talk.on && (!!micProblem || dictation.state === 'working' || !props.model)}
              title={
                talk.on
                  ? 'End the conversation'
                  : (micProblem ??
                    `Conversation: speak, pause, and it is sent; the answer is read aloud${props.me.speech.output === 'off' ? ' (reading aloud is off here)' : ''}, then it listens again. No need to touch the screen.`)
              }
              aria-label={talk.on ? 'End the conversation' : 'Start a conversation'}
              aria-pressed={talk.on}
            >
              <AudioLines size={17} />
            </button>
          )}
          {speech !== 'off' && dictation.state === 'recording' && (
            <button className="icon-btn" onClick={() => (talk.on ? (endConversation(), dictation.cancel()) : dictation.cancel())} title="Discard the recording" aria-label="Discard the recording">
              <X size={17} />
            </button>
          )}
          {speech !== 'off' &&
            (dictation.state === 'recording' ? (
              <button className="mic-btn on" onClick={dictation.finish} title="Done: write it down" aria-label="Finish dictating">
                <Check size={17} />
              </button>
            ) : (
              <button
                className="mic-btn"
                onClick={() => dictation.start()}
                disabled={!!micProblem || dictation.state === 'working' || talk.on}
                title={micProblem ?? (speech === 'browser' ? 'Dictate (your browser recognizes the speech)' : 'Dictate')}
                aria-label="Dictate"
              >
                <Mic size={17} />
              </button>
            ))}
          {props.busy ? (
            <button className="send-btn" onClick={props.onStop} title="Stop" aria-label="Stop">
              <Square size={14} fill="currentColor" />
            </button>
          ) : (
            <button className="send-btn" onClick={submit} disabled={(!text.trim() && files.length === 0) || !props.model} title="Send" aria-label="Send">
              <ArrowUp size={18} />
            </button>
          )}
        </div>
      </div>
      {props.notice && (
        <div className={`command-notice${props.notice.error ? ' error' : ''}`} role="status">{props.notice.text}</div>
      )}
      {props.me.notice && <div className="notice">{props.me.notice}</div>}
    </div>
  )
}

function BranchNav({ m, siblings, onSwitch }: { m: Message; siblings: Message[]; onSwitch: (m: Message) => void }) {
  if (siblings.length < 2) return null
  const i = siblings.findIndex((s) => s.id === m.id)
  return (
    <span className="branch-nav">
      <button className="icon-btn" disabled={i <= 0} onClick={() => onSwitch(siblings[i - 1]!)} aria-label="Previous version">
        <ChevronLeft size={15} />
      </button>
      {i + 1} / {siblings.length}
      <button className="icon-btn" disabled={i >= siblings.length - 1} onClick={() => onSwitch(siblings[i + 1]!)} aria-label="Next version">
        <ChevronRight size={15} />
      </button>
    </span>
  )
}

/** Props of a message are the same when everything is, the versions beside it compared by id
 * (that list is made anew for every render). */
function sameMessageProps<P extends { siblings: Message[] }>(a: P, b: P): boolean {
  for (const k in a) {
    if (k === 'siblings') continue
    if (!Object.is(a[k], b[k])) return false
  }
  return a.siblings.length === b.siblings.length && a.siblings.every((s, i) => s.id === b.siblings[i]!.id)
}

const UserMessage = memo(function UserMessage({ m, siblings, onSwitch, onEdit, busy, settled }: { m: Message; siblings: Message[]; onSwitch: (m: Message) => void; onEdit: (m: Message, t: string) => void; busy: boolean; settled: boolean }) {
  const [editing, setEditing] = useState(false)
  const [text, setText] = useState(m.content)
  if (editing) {
    return (
      <div className="msg user" data-mid={m.id}>
        <div className="msg-edit">
          <textarea className="input" value={text} onChange={(e) => setText(e.target.value)} autoFocus aria-label="Edit message" />
          <div className="row" style={{ justifyContent: 'flex-end', marginTop: 6 }}>
            <button className="btn small" onClick={() => setEditing(false)}>Cancel</button>
            <button
              className="btn small primary"
              disabled={!text.trim() || busy}
              onClick={() => {
                setEditing(false)
                onEdit(m, text)
              }}
            >
              Send
            </button>
          </div>
        </div>
      </div>
    )
  }
  return (
    <div className={`msg user${settled ? ' settled' : ''}`} data-mid={m.id}>
      {m.parts.some((p) => p.type === 'attachment') && (
        <div className="row" style={{ flexWrap: 'wrap', gap: 6, justifyContent: 'flex-end', marginBottom: 4 }}>
          {m.parts.map((p) =>
            p.type !== 'attachment' ? null : p.mediaType.startsWith('image/') ? (
              <a key={p.id} href={`/api/attachments/${p.id}`} target="_blank" rel="noreferrer" title={p.name}>
                <img src={`/api/attachments/${p.id}`} alt={p.name} style={{ maxHeight: 160, maxWidth: 260, borderRadius: 8, display: 'block' }} />
              </a>
            ) : (
              <a key={p.id} className="badge" href={`/api/attachments/${p.id}`} target="_blank" rel="noreferrer">
                <FileText size={12} /> {p.name} · {fileSize(p.size)}
              </a>
            ),
          )}
        </div>
      )}
      {m.content && <div className="bubble">{m.content}</div>}
      <div className="tools">
        <BranchNav m={m} siblings={siblings} onSwitch={onSwitch} />
        <CopyButton text={m.content} />
        <button className="icon-btn" title="Edit" aria-label="Edit" disabled={busy} onClick={() => { setText(m.content); setEditing(true) }}>
          <Pencil size={15} />
        </button>
      </div>
    </div>
  )
}, sameMessageProps)

const AssistantMessage = memo(function AssistantMessage(props: { m: Message; modelName?: string; siblings: Message[]; onSwitch: (m: Message) => void; streaming: boolean; speech: SpeechMode; canRegenerate: boolean; onRegenerate: (m: Message) => void; settled: boolean }) {
  const { m, streaming } = props
  const reading = useReading()
  const mine = reading.id === m.id
  // nothing on the page shows work yet, or any more: no text, and no step that is thinking, running or asking
  // (the model can be quiet for minutes while it thinks or writes out a long tool call)
  const last = m.parts[m.parts.length - 1]
  const lastBusy = !!last && (last.type === 'reasoning' || ('status' in last && ['starting', 'running', 'asking'].includes(last.status)))
  const activity = streaming ? m.activity : null
  const waiting = streaming && !m.content && !lastBusy
  const commands = useMemo(() => backgroundCommands(m.parts), [m.parts])
  return (
    <div className={`msg assistant${props.settled ? ' settled' : ''}`} data-mid={props.m.id}>
      <div className="assistant-head" title={m.modelName ?? undefined}>{props.modelName ?? m.modelName ?? 'Assistant'}</div>
      {m.parts.length > 0 && (
        <div className="parts">
          {m.parts.map((p, i) => (
            <PartView key={i} p={p} live={streaming && i === m.parts.length - 1 && !m.content} commands={commands} />
          ))}
        </div>
      )}
      {waiting && !activity && (
        <div className="status-line">
          <span className="spinner" /> Thinking…
        </div>
      )}
      {m.content && (
        <div className={streaming ? 'streaming' : undefined}>
          <Markdown text={m.content + (streaming && !activity ? ' ▍' : '')} />
        </div>
      )}
      {activity && (
        <div className="status-line" style={m.content ? { marginTop: 8 } : undefined}>
          <span className="spinner" /> {activityText(activity)}
        </div>
      )}
      {m.status === 'error' && (
        <div className="banner error" style={{ marginTop: 8 }}>
          <TriangleAlert size={14} style={{ verticalAlign: -2 }} /> {m.error ?? 'The answer failed.'}
        </div>
      )}
      {m.status === 'stopped' && <div className="faint" style={{ fontSize: 13, marginTop: 4 }}>Stopped.</div>}
      {!streaming && (
        <div className="tools">
          <BranchNav m={m} siblings={props.siblings} onSwitch={props.onSwitch} />
          {m.content && <CopyButton text={m.content} />}
          {m.content && props.speech !== 'off' && (
            mine && reading.state !== 'idle' ? (
              <button className="icon-btn" title="Stop reading" aria-label="Stop reading" onClick={stopReading}>
                {reading.state === 'loading' ? <span className="spinner" /> : <Square size={13} fill="currentColor" />}
              </button>
            ) : (
              <button className="icon-btn" title="Read aloud" aria-label="Read aloud" onClick={() => read(props.speech, m.id, m.content)}>
                <Volume2 size={15} />
              </button>
            )
          )}
          {props.canRegenerate && (
            <button className="icon-btn" title="Answer again" aria-label="Answer again" onClick={() => props.onRegenerate(m)}>
              <RefreshCw size={15} />
            </button>
          )}
          {(m.inputTokens > 0 || m.outputTokens > 0) && (
            <span className="meta" title={`${m.inputTokens.toLocaleString()} input tokens, ${m.outputTokens.toLocaleString()} output tokens`}>
              {num(m.inputTokens + m.outputTokens)} tokens · {usd(m.costUsd)}
              {m.durationMs ? ` · ${(m.durationMs / 1000).toFixed(1)} s` : ''}
            </span>
          )}
          {mine && reading.error && <span className="error-text" style={{ fontSize: 13, marginLeft: 6 }}>{reading.error}</span>}
        </div>
      )}
    </div>
  )
}, sameMessageProps)

/** What the model is busy with while nothing of it shows yet. */
function activityText(a: Activity): string {
  if (a.kind === 'thinking') return 'Thinking…'
  // the server writes as many answers at once as it may: this one waits in line
  if (a.kind === 'queued') return a.ahead > 0 ? `Waiting for a free place on the server (${a.ahead} ahead)…` : 'Waiting for a free place on the server…'
  const what: Record<string, string> = {
    write_file: 'Writing a file',
    edit_file: 'Writing an edit to a file',
    run_command: 'Writing a command',
    Task: 'Briefing a sub-agent',
    Agent: 'Briefing a sub-agent',
  }
  // short calls are there at once: the size only says something for long ones
  const size = a.chars >= 2000 ? ` (${a.chars >= 100_000 ? Math.round(a.chars / 1000) : (a.chars / 1000).toFixed(1)} KB so far)` : ''
  return `${what[a.tool] ?? 'Preparing a step'}…${size}`
}

const str = (v: unknown) => (typeof v === 'string' ? v : v == null ? '' : JSON.stringify(v))

/** The commands started in the background (or still running) among these parts, by the id
 * `command_output` and `stop_command` refer to them with ("… as bg123x45 …" in run_command's output). */
export function backgroundCommands(parts: Part[]): Map<string, string> {
  const map = new Map<string, string>()
  for (const p of parts) {
    if (p.type !== 'tool' || p.tool !== 'run_command' || !p.output) continue
    for (const m of p.output.matchAll(/\bas (bg[0-9a-z]+)/g)) map.set(m[1], str(p.input?.command))
  }
  return map
}

/** One line saying what a tool call on the person's computer does. */
function toolSummary(p: ToolPart, commands?: Map<string, string>): { verb: string; what: string; mono: boolean } {
  const i = p.input ?? {}
  const cmd = () => commands?.get(str(i.id)) || str(i.id)
  if (p.feature === 'generate') {
    const kind = p.tool === 'generate_audio' ? 'Speech' : p.tool === 'generate_video' ? (str(i.image) ? 'Video from a picture' : 'Video') : 'Picture'
    return { verb: `${kind} by ${p.connector}:`, what: str(i.prompt) || str(i.text), mono: false }
  }
  switch (p.feature === 'connector' || p.feature === 'mcp' ? '' : p.tool) {
    case 'run_command': return { verb: 'Run', what: str(i.command), mono: true }
    case 'command_output': return { verb: 'Follow', what: cmd(), mono: true }
    case 'bridge_ssh': return { verb: `${str(i.host)}:`, what: str(i.command), mono: true }
    case 'bridge_hosts': return { verb: "List the computer's SSH hosts", what: '', mono: false }
    case 'stop_command': return { verb: 'Stop', what: cmd(), mono: true }
    case 'collect_files': return { verb: 'Gather files', what: str(i.query) || (Array.isArray(i.terms) ? i.terms.join(', ') : ''), mono: false }
    case 'read_file': return { verb: 'Read', what: str(i.path), mono: true }
    case 'write_file': return { verb: 'Write', what: str(i.path), mono: true }
    case 'edit_file': return { verb: 'Edit', what: str(i.path), mono: true }
    case 'list_files': return { verb: 'List', what: str(i.path) || '.', mono: true }
    case 'search_files': return { verb: 'Search', what: str(i.pattern), mono: true }
    case 'list_ports': return { verb: 'Look at the ports', what: '', mono: false }
    case 'list_chat_files': return { verb: "Look at the chat's files", what: '', mono: false }
    case 'save_chat_file': return { verb: 'Save a chat file as', what: str(i.path), mono: true }
    case 'set_app_port': return { verb: 'Point the web address at port', what: str(i.port), mono: true }
    case 'add_port': return { verb: 'Make port reachable', what: `${str(i.port)}${i.name ? ` (${str(i.name)})` : ''}`, mono: false }
    case 'browser_navigate': return { verb: 'Open', what: str(i.url), mono: false }
    case 'browser_snapshot': return { verb: 'Read the page', what: '', mono: false }
    case 'browser_click': return { verb: 'Click', what: `element ${str(i.ref)}`, mono: false }
    case 'browser_type': return { verb: 'Type', what: str(i.text), mono: false }
    case 'browser_back': return { verb: 'Go back', what: '', mono: false }
    default: return { verb: p.connector ? `${p.connector}:` : 'Tool', what: p.tool, mono: true }
  }
}

const TOOL_STATUS: Record<string, string> = { denied: 'declined', blocked: 'blocked by policy', timeout: 'timed out', error: 'failed', asking: 'waiting for you', stopped: 'stopped' }

/** Allow / Decline for a call that waits for the person. */
function Decide({ id }: { id: string }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const qc = useQueryClient()
  const decide = (allow: boolean) => {
    setBusy(true)
    setError(null)
    api.post(`/tool-calls/${id}/decision`, { allow }).then(() => qc.invalidateQueries({ queryKey: ['chats-waiting'] })).catch((e) => {
      setBusy(false)
      setError(e instanceof Error ? e.message : String(e))
    })
  }
  return (
    <div className="row" style={{ gap: 8 }}>
      <span className="muted grow" style={{ fontSize: 13 }}>The model wants to run this. Allow it?</span>
      <button className="btn small" disabled={busy} onClick={() => decide(false)}>Decline</button>
      <button className="btn small primary" disabled={busy} onClick={() => decide(true)}>Allow</button>
      {error && <span className="error-text" style={{ fontSize: 13 }}>{error}</span>}
    </div>
  )
}

/** A tool call (on the person's computer through Agora Desktop, or of an MCP server): what it did, and its output when opened. */
export function ToolPartView({ p, commands }: { p: ToolPart; commands?: Map<string, string> }) {
  const Icon = p.feature === 'code' || p.feature === 'bridge' ? Terminal : p.feature === 'browser' ? Globe : p.feature === 'mcp' ? Wrench : p.feature === 'generate' ? (p.tool === 'generate_audio' ? AudioLines : p.tool === 'generate_video' ? Film : ImageIcon) : Plug
  const s = toolSummary(p, commands)
  const i = p.input ?? {}
  const builtin = p.feature !== 'connector' && p.feature !== 'mcp' && p.feature !== 'generate'
  const failed = p.status !== 'running' && p.status !== 'done'
  const asking = p.status === 'asking'
  const call = (
    <details className="tool" style={p.agent ? { marginLeft: 18 } : undefined} open={asking || (p.status === 'running' && !!p.output) ? true : undefined}>
      <summary>
        {p.status === 'running' ? <span className="spinner" /> : <Icon size={14} />}
        <span>{s.verb}</span>
        {s.what && <span className={`q${s.mono ? ' mono' : ''}`} style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', minWidth: 0 }}>{s.what}</span>}
        <span className="grow" />
        {failed && <span className={p.status === 'error' || p.status === 'timeout' ? 'error-text' : 'badge warn'}>{TOOL_STATUS[p.status] ?? p.status}</span>}
      </summary>
      <div className="tool-body">
        {asking && <Decide id={p.id} />}
        {builtin && p.tool === 'run_command' ? (
          <pre>$ {str(i.command)}</pre>
        ) : builtin && p.tool === 'bridge_ssh' ? (
          <>
            <div className="faint" style={{ fontSize: 13 }}>
              Over SSH from the person's computer to <code>{str(i.host)}{i.port ? `:${str(i.port)}` : ''}</code>
            </div>
            <pre>$ {str(i.command)}</pre>
            {!!i.stdin && <pre>{str(i.stdin)}</pre>}
          </>
        ) : builtin && (p.tool === 'command_output' || p.tool === 'stop_command') ? (
          <>
            {commands?.has(str(i.id)) && <pre>$ {commands.get(str(i.id))}</pre>}
            <div className="faint" style={{ fontSize: 13 }}>
              {p.tool === 'stop_command' ? 'Ends' : 'Reads what it printed since the last look'} (background command {str(i.id)})
              {p.tool === 'command_output' && Number(i.waitSecs) > 0 && `, waiting up to ${Number(i.waitSecs)} s for it to end`}
              {p.tool === 'command_output' && !!i.until && <> or to print <code>{str(i.until)}</code></>}
            </div>
          </>
        ) : builtin && p.tool === 'collect_files' ? (
          <div className="faint" style={{ fontSize: 13 }}>
            {[Array.isArray(i.terms) && i.terms.length > 0 && `Terms: ${i.terms.join(', ')}`, Array.isArray(i.paths) && i.paths.length > 0 && `Paths: ${i.paths.join(', ')}`].filter(Boolean).join(' · ')}
          </div>
        ) : builtin && p.tool === 'edit_file' ? (
          <>
            <pre className="del">{str(i.old)}</pre>
            <pre className="add">{str(i.new)}</pre>
          </>
        ) : builtin && p.tool === 'write_file' ? (
          <pre>{str(i.content)}</pre>
        ) : (
          Object.keys(i).length > 0 && !(builtin && Object.keys(i).length === 1 && s.what) && <pre>{JSON.stringify(i, null, 2)}</pre>
        )}
        {p.error && <div className="error-text" style={{ fontSize: 13, whiteSpace: 'pre-wrap' }}>{p.error}</div>}
        {p.output && <pre className="out">{p.output}</pre>}
        {p.feature !== 'generate' &&
          p.media?.map((f, i) => (
            <div key={i} className="faint" style={{ fontSize: 13 }}>
              Shown to the model: {f.name}
            </div>
          ))}
      </div>
    </details>
  )
  const shown = p.media?.filter((f) => f.id && f.mediaType.startsWith('image/')) ?? []
  const sounds = p.media?.filter((f) => f.id && f.mediaType.startsWith('audio/')) ?? []
  const videos = p.media?.filter((f) => f.id && f.mediaType.startsWith('video/')) ?? []
  if (shown.length === 0 && sounds.length === 0 && videos.length === 0) return call
  return (
    <>
      {call}
      <div className="tool-images" style={p.agent ? { marginLeft: 18 } : undefined}>
        {shown.map((f) => (
          <a key={f.id} href={`/api/attachments/${f.id}`} target="_blank" rel="noreferrer" title={f.name}>
            <img src={`/api/attachments/${f.id}`} alt={f.name} loading="lazy" />
          </a>
        ))}
        {sounds.map((f) => (
          <div key={f.id} className="tool-audio">
            <audio controls preload="metadata" src={`/api/attachments/${f.id}`} />
            <a href={`/api/attachments/${f.id}`} download={f.name} className="faint">Download</a>
          </div>
        ))}
        {videos.map((f) => (
          <div key={f.id} className="tool-video">
            <video controls playsInline preload="metadata" src={`/api/attachments/${f.id}`} />
            <a href={`/api/attachments/${f.id}`} download={f.name} className="faint">Download</a>
          </div>
        ))}
      </div>
    </>
  )
}

function PartView({ p, live, commands }: { p: Part; live: boolean; commands?: Map<string, string> }) {
  if (p.type === 'tool') return <ToolPartView p={p} commands={commands} />
  if (p.type === 'cloud') {
    const where = p.name ? `${p.name}${p.shared && p.owner ? ` (of ${p.owner})` : ''}` : p.shared ? 'a shared environment' : 'your cloud environment'
    return (
      <div className={p.status === 'error' ? 'error-text' : 'faint'} style={{ fontSize: 13, display: 'flex', gap: 6, alignItems: 'center' }}>
        {p.status === 'starting' ? <span className="spinner" /> : <Server size={14} />}
        {p.status === 'starting' ? (
          <span>
            {p.detail ?? 'Starting'} ({where})…
          </span>
        ) : p.status === 'ready' ? (
          <span>
            Working in <Link to="/cloud">{where}</Link>, in <code>{p.folder}</code>
            {p.app && (
              <>
                {' '}· web app (port {p.app.guestPort}):{' '}
                {p.app.localOnly ? <code>{p.app.address}</code> : <a href={p.app.address} target="_blank" rel="noreferrer">{p.app.address}</a>}
              </>
            )}
          </span>
        ) : (
          <span>
            {p.name ? where : where[0].toUpperCase() + where.slice(1)} couldn't be started: {p.detail}. <Link to="/cloud">See its page</Link>
          </span>
        )}
      </div>
    )
  }
  if (p.type === 'attachment') return null
  if (p.type === 'agent') {
    // (`type` is the part's own kind: the server sends the agent type's name beside it)
    const agentType = p.agentType ?? null
    return (
      <details className="tool">
        <summary>
          {p.status === 'running' ? <span className="spinner" /> : <Bot size={14} />}
          <span>{agentType ? `Sub-agent (${agentType})` : 'Sub-agent'}</span>
          <span className="q" style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', minWidth: 0 }}>{p.description}</span>
          <span className="grow" />
          {p.model && <span className="faint" title="The model it runs on, and its effort">{p.model}{p.effort ? ` · ${p.effort}` : ''}</span>}
          {p.steps > 0 && <span className="faint">{plural(p.steps, 'step')}</span>}
          {p.status === 'background' && <span className="faint" title="It goes on after this answer and reports back into the chat when it is done">Runs in the background</span>}
          {p.chat && (
            <Link to={`/c/${p.chat}`} className="agent-open" title="Open the sub-agent's own chat: read along, or write to it" onClick={(e) => e.stopPropagation()}>
              Open
            </Link>
          )}
          {(p.status === 'error' || p.status === 'stopped') && <span className="error-text">{p.status === 'stopped' ? 'Stopped' : 'Failed'}</span>}
        </summary>
        <div className="tool-body">
          <pre>{p.prompt}</pre>
          {p.error && <div className="error-text" style={{ fontSize: 13, whiteSpace: 'pre-wrap' }}>{p.error}</div>}
          {p.output && <pre className="out">{p.output}</pre>}
        </div>
      </details>
    )
  }
  if (p.type === 'compaction') {
    return (
      <div className="faint" style={{ fontSize: 13, display: 'flex', gap: 6, alignItems: 'center' }} title={p.error ?? undefined}>
        {p.status === 'running' ? <span className="spinner" /> : <Shrink size={14} />}
        {p.status === 'running'
          ? 'Summarizing the conversation to make room…'
          : p.status === 'done'
            ? 'The earlier conversation was summarized to make room.'
            : 'The conversation could not be summarized.'}
      </div>
    )
  }
  if (p.type === 'reasoning') {
    return (
      <details className="reasoning" open={live}>
        <summary>
          <Brain size={14} /> {live ? 'Thinking…' : 'Thought process'}
        </summary>
        <div className="reasoning-text">{p.text}</div>
      </details>
    )
  }
  if (p.type === 'search' || p.type === 'knowledge') {
    const n = p.results?.length ?? 0
    const Icon = p.type === 'knowledge' ? BookOpen : Search
    return (
      <details className="tool">
        <summary>
          {p.status === 'running' ? <span className="spinner" /> : <Icon size={14} />}
          {p.type === 'knowledge' && <span>{p.source}:</span>}
          <span className="q">{p.query}</span>
          <span className="grow" />
          {p.status === 'done' && <span className="faint">{plural(n, p.type === 'knowledge' ? 'passage' : 'result')}</span>}
          {p.status === 'error' && <span className="error-text">{p.error ?? 'failed'}</span>}
          {p.status === 'stopped' && <span className="faint">stopped</span>}
        </summary>
        {n > 0 && (
          <div className="sources">
            {p.results!.map((r, i) => (
              <a key={i} className="source" href={r.url} target="_blank" rel="noopener noreferrer" title={r.snippet}>
                <span className="host">{p.type === 'knowledge' ? r.snippet : hostOf(r.url)}</span>
                <span className="t">{r.title || r.url}</span>
              </a>
            ))}
          </div>
        )}
      </details>
    )
  }
  return (
    <div className="tool-chip">
      {p.status === 'running' ? <span className="spinner" /> : <FileText size={14} />}
      <span>Read</span>
      <a className="q" href={p.url} target="_blank" rel="noopener noreferrer">
        {p.title || hostOf(p.url)}
      </a>
      {p.status === 'error' && <span className="error-text">{p.error}</span>}
      {p.status === 'stopped' && <span className="faint">stopped</span>}
    </div>
  )
}

/** The chat's project: a click lists the projects to move the chat to; each has a way to its page. */
function ProjectMenu({ projects, current, currentName, onPick, hero }: { projects: ProjectSummary[]; current: string | null; currentName: string | null | undefined; onPick: (id: string | null) => void; hero?: boolean }) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const close = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false)
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false)
    window.addEventListener('mousedown', close)
    window.addEventListener('keydown', esc)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', esc)
    }
  }, [open])
  const pick = (p: string | null) => {
    setOpen(false)
    onPick(p)
  }
  const named = !!current && !!currentName
  return (
    <div className={`model-picker project-menu${hero ? ' hero' : ''}`} ref={ref}>
      <button
        className={`btn ${hero ? '' : 'ghost '}project-pick${named ? ' on' : ''}`}
        onClick={() => setOpen(!open)}
        aria-haspopup="listbox"
        aria-expanded={open}
        title="The project of this chat: its instructions and files go with every answer"
      >
        <FolderKanban size={hero ? 17 : 15} />{' '}
        <span className="project-name">{named ? (hero ? <>Project: <b>{currentName}</b></> : currentName) : hero ? 'No project: choose one' : 'No project'}</span>{' '}
        <ChevronDown size={15} />
      </button>
      {open && (
        <div className="menu" role="listbox">
          <div className={`menu-item project-item${current ? '' : ' selected'}`}>
            <button role="option" aria-selected={!current} className="grow" onClick={() => pick(null)}>
              <span className="check">{!current && <Check size={14} />}</span> No project
            </button>
          </div>
          {projects.map((p) => (
            <div key={p.id} className={`menu-item project-item${p.id === current ? ' selected' : ''}`}>
              <button role="option" aria-selected={p.id === current} className="grow" onClick={() => pick(p.id)} title={hero ? 'Start the chat in the project' : 'Move this chat to the project'}>
                <span className="check">{p.id === current && <Check size={14} />}</span>
                <span className="grow" style={{ minWidth: 0 }}>
                  <span style={{ fontWeight: 600 }}>{p.name}</span>
                  {!p.mine && <span className="sub"> · shared by {p.owner}</span>}
                </span>
              </button>
              <Link to={`/projects/${p.id}`} className="icon-btn" title="The project's settings: instructions, files, repository" aria-label={`Settings of ${p.name}`} onClick={() => setOpen(false)}>
                <Settings2 size={15} />
              </Link>
            </div>
          ))}
          <div className="menu-foot">
            <Link to="/projects" onClick={() => setOpen(false)}>
              <FolderPlus size={14} /> {projects.length ? 'All projects' : 'Create a project'}
            </Link>
          </div>
        </div>
      )}
    </div>
  )
}

/** Projects shown as buttons on the start page. */
const RECENT_PROJECTS = 5

/** The projects the person chatted in last, one click to start the new chat in one (again: without it). */
function RecentProjects({ projects, current, onPick }: { projects: ProjectSummary[]; current: string | null; onPick: (id: string | null) => void }) {
  const recent = projects
    .filter((p) => p.lastChatAt)
    .sort((a, b) => b.lastChatAt!.localeCompare(a.lastChatAt!))
    .slice(0, RECENT_PROJECTS)
  if (recent.length === 0) return null
  return (
    <div className="recent-projects" role="group" aria-label="Recent projects">
      {recent.map((p) => {
        const on = p.id === current
        return (
          <button
            key={p.id}
            className={`recent-project${on ? ' on' : ''}`}
            aria-pressed={on}
            title={on ? 'Start the chat without a project' : `Start the chat in ${p.name}`}
            onClick={() => onPick(on ? null : p.id)}
          >
            {p.name}
          </button>
        )
      })}
    </div>
  )
}

function ChatSettings({ initial, onClose, onSave }: { initial: string; onClose: () => void; onSave: (s: string) => void }) {
  const [s, setS] = useState(initial)
  return (
    <Dialog title="Chat instructions" onClose={onClose}>
      <label className="field">
        <span>Instructions for the model in this chat</span>
        <textarea className="input" rows={8} value={s} onChange={(e) => setS(e.target.value)} placeholder="e.g. Answer in German. Be concise. You are reviewing Rust code." />
        <div className="hint">Added to your organization's instructions for every answer in this chat.</div>
      </label>
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" onClick={() => onSave(s)}>Save</button>
      </div>
    </Dialog>
  )
}
