// Typed client for the Agora REST API.

export class ApiError extends Error {
  status: number
  code: string
  constructor(status: number, code: string, message: string) {
    super(message)
    this.status = status
    this.code = code
  }
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { 'x-agora': '1' }
  let payload: BodyInit | undefined
  if (body !== undefined) {
    headers['content-type'] = 'application/json'
    payload = JSON.stringify(body)
  }
  const res = await fetch(`/api${path}`, { method, headers, body: payload, credentials: 'same-origin' })
  if (res.status === 204) return undefined as T
  const text = await res.text()
  let data: any
  try {
    data = text ? JSON.parse(text) : undefined
  } catch {
    data = undefined
  }
  if (!res.ok) throw new ApiError(res.status, data?.error ?? 'error', data?.message ?? res.statusText)
  return data as T
}

export const api = {
  get: <T>(p: string) => request<T>('GET', p),
  post: <T>(p: string, b?: unknown) => request<T>('POST', p, b ?? {}),
  put: <T>(p: string, b?: unknown) => request<T>('PUT', p, b ?? {}),
  patch: <T>(p: string, b?: unknown) => request<T>('PATCH', p, b ?? {}),
  del: <T>(p: string) => request<T>('DELETE', p),
}

/** POSTs (or GETs) and reads a server-sent event stream of JSON events. */
export async function streamEvents(
  path: string,
  body: unknown | undefined,
  onEvent: (e: StreamEvent) => void,
  signal?: AbortSignal,
): Promise<void> {
  const init: RequestInit = { method: body === undefined ? 'GET' : 'POST', headers: { 'x-agora': '1' }, credentials: 'same-origin', signal }
  if (body !== undefined) {
    ;(init.headers as Record<string, string>)['content-type'] = 'application/json'
    init.body = JSON.stringify(body)
  }
  const res = await fetch(`/api${path}`, init)
  if (!res.ok) {
    const data = await res.json().catch(() => undefined)
    throw new ApiError(res.status, data?.error ?? 'error', data?.message ?? res.statusText)
  }
  const reader = res.body!.getReader()
  const decoder = new TextDecoder()
  let buf = ''
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    buf += decoder.decode(value, { stream: true })
    let idx: number
    while ((idx = buf.indexOf('\n\n')) >= 0) {
      const raw = buf.slice(0, idx)
      buf = buf.slice(idx + 2)
      const data = raw
        .split('\n')
        .filter((l) => l.startsWith('data:'))
        .map((l) => l.slice(5).replace(/^ /, ''))
        .join('\n')
      if (!data) continue
      try {
        onEvent(JSON.parse(data))
      } catch {
        /* keep-alive or garbage */
      }
    }
  }
}

// ---- types (mirror the server's camelCase JSON) ----

export type Role = 'owner' | 'admin' | 'auditor' | 'member'

export interface User {
  id: string
  email: string | null
  name: string
  role: Role
  status: string
}

/** `GET /api/chats/{id}`: the chat with all its messages */
export interface ChatData {
  chat: Chat
  /** the name of the chat's project */
  project: string | null
  /** a sub-agent's chat: the chat that started it */
  parent?: { id: string; title: string } | null
  messages: Message[]
  /** answers being written right now, to be followed */
  live: string[]
  /** messages typed while an answer is written: the server sends them when it ends */
  queue?: QueueInfo
  /** given back as `?since=`: only the messages that changed since then are sent … */
  syncedAt?: string
  /** … with every message the chat has (only in an answer to `?since=`) */
  ids?: string[]
}

/** A message waiting in a chat's queue (its files without their content). */
export interface QueuedItem {
  id: string
  text: string
  files: { name: string; mediaType: string; size: number }[]
}
export interface QueueInfo {
  items: QueuedItem[]
  /** why they wait for the person instead of going out ('stopped': the answer was stopped) */
  held: string | null
}
/** What a change to the queue answers: the queue, and whether an answer was started for it. */
export interface QueueChange {
  queue: QueueInfo
  started: boolean
}

export interface Me {
  user: User | null
  organization: string
  notice: string | null
  webSearch: boolean
  defaultModelId: string | null
  allowUserSystemPrompt: boolean
  /** may connect a mailbox and HTTP listeners under Connectors */
  personalConnectors: boolean
  /** may sign in with Agora Desktop */
  desktop: boolean
  /** dictation and reading aloud: off, by the browser itself, or by the organization's speech service */
  speech: { input: 'off' | 'browser' | 'provider'; output: 'off' | 'browser' | 'provider'; voices: string[] }
}

export const canAdmin = (u?: User | null) => u?.role === 'owner' || u?.role === 'admin'
export const canAudit = (u?: User | null) => canAdmin(u) || u?.role === 'auditor'

export interface ModelInfo {
  id: string
  name: string
  model: string
  description: string | null
  provider: string
  kind: 'anthropic' | 'openai' | 'claude_code'
  contextWindow: number | null
  inputPrice: number
  outputPrice: number
  tools: boolean
  vision: boolean
  reasoning: boolean
  effort: string | null
  webSearch: boolean
}

export interface ChatSummary {
  id: string
  title: string
  pinned: boolean
  modelId: string | null
  updatedAt: string
  projectId: string | null
  /** the project's name */
  project: string | null
  /** an answer is being written (on the server: it goes on without the browser) */
  answering: boolean
  /** an answer came in since the person last opened the chat */
  unread: boolean
  /** `/schedule`: the chat's prompt is sent on a schedule */
  schedule?: ScheduleInfo | null
  /** a sub-agent's chat: the chat that started it */
  parentId?: string | null
}

/** A chat's schedule (`/schedule`): its prompt is sent by the server at these times. */
export interface ScheduleInfo {
  /** e.g. `daily at 08:00`, `every 30 minutes` */
  label: string
  /** the next run (ISO time) */
  next: string
  prompt: string
  /** the time zone times of day are in */
  tz: string
  lastRun?: string | null
  /** why the last run didn't happen or failed */
  lastError?: string | null
}

export interface ProjectSummary {
  id: string
  name: string
  description: string
  access: 'private' | 'everyone' | 'groups'
  updatedAt: string
  /** made by the person asking (only they can change it) */
  mine: boolean
  owner: string
  /** the person's own chats in it */
  chats: number
  /** when the person's own chats in it were last active (null: none yet) */
  lastChatAt: string | null
  files: number
  /** new chats of the person's start with Server on */
  cloudDefault: boolean
  /** the cloud environment its chats work in: the project's, and what the person chose instead for their own */
  envId: string | null
  myEnvId: string | null
}

export interface ProjectFile {
  id: string
  name: string
  mediaType: string
  size: number
  /** text files: their length; images and PDFs: null */
  chars: number | null
  createdAt: string
}

/** What a person chose for their own chats in a project. */
export interface ProjectPrefs {
  cloudDefault: boolean
  /** the cloud environment the person's chats in it work in, instead of the project's */
  envId: string | null
  /** in the cloud environment, without asking: file changes */
  autoFiles: boolean
  /** and commands: none, those beginning like one of autoAllow, or all */
  autoCommands: 'none' | 'listed' | 'all'
  autoAllow: string[]
  /** per MCP server (its id), the calls that run without asking: its read-only tools or all (servers not named ask) */
  autoMcp: Record<string, McpChoice>
}

/** What runs without asking of an MCP server, in a person's chats of a project. */
export type McpChoice = 'ask' | 'read' | 'all'

export interface Project extends Omit<ProjectSummary, 'chats' | 'files' | 'cloudDefault' | 'myEnvId'> {
  instructions: string
  /** the repository cloned into the project's folder in a cloud environment */
  gitUrl: string | null
  files: ProjectFile[]
  limits: { files: number; textChars: number; mediaBytes: number }
  prefs: ProjectPrefs
  /** for its owner: who it is shared with, and the groups they can choose */
  groupIds?: string[]
  groups?: { id: string; name: string }[]
}

export interface Chat {
  id: string
  userId: string
  title: string
  modelId: string | null
  systemPrompt: string | null
  projectId: string | null
  settings: { webSearch?: boolean; knowledge?: boolean; mcp?: boolean; cloud?: boolean; /** the cloud environment the chat works in */ cloudEnv?: string | null; effort?: string | null; /** `/continue` is on until then (ISO time) */ continueUntil?: string | null; schedule?: ScheduleInfo | null }
  leafId: string | null
  pinned: boolean
  createdAt: string
  updatedAt: string
  deletedAt: string | null
  /** a sub-agent's chat: the chat that started it, and what it was started as */
  parentChatId?: string | null
  agent?: AgentInfo | null
}

/** What a sub-agent's chat was started as. */
export interface AgentInfo {
  description: string
  /** the agent type's name */
  type?: string | null
  /** it keeps running after the answer that started it and reports back by itself */
  background: boolean
  reported: boolean
  depth: number
  /** the git worktree it works in (a cloud environment), and its branch */
  worktree?: string | null
  branch?: string | null
}

export interface SearchHit {
  title: string
  url: string
  snippet?: string
}

export type Part =
  | { type: 'reasoning'; text: string }
  | { type: 'search'; id: string; engine: string; query: string; status: 'running' | 'done' | 'error' | 'stopped'; results?: SearchHit[]; error?: string | null }
  | { type: 'fetch'; id: string; url: string; title?: string; status: 'running' | 'done' | 'error' | 'stopped'; error?: string | null }
  | { type: 'knowledge'; id: string; source: string; query: string; status: 'running' | 'done' | 'error' | 'stopped'; results?: SearchHit[]; error?: string | null }
  | ToolPart
  | { type: 'attachment'; id: string; name: string; mediaType: string; size: number }
  | { type: 'agent'; id: string; description: string; prompt: string; status: 'running' | 'background' | 'done' | 'error' | 'stopped'; steps: number; output?: string; error?: string | null; /** the agent's own chat (none: it ran inside the answer) */ chat?: string | null; background?: boolean; /** the agent type's name */ agentType?: string | null; /** the name of the model it runs on, and its effort */ model?: string | null; effort?: string | null }
  | { type: 'compaction'; id: string; status: 'running' | 'done' | 'error' | 'stopped'; error?: string | null }
  | CloudPart

/** The cloud environment an answer works in, while it is started and the folder made. */
export interface CloudPart {
  type: 'cloud'
  id: string
  status: 'starting' | 'ready' | 'error'
  detail?: string | null
  envId: string
  /** the environment's name (answers from before environments had names: none) */
  name?: string
  /** someone else's environment, shared with the person: its owner */
  shared: boolean
  owner?: string | null
  project: string | null
  folder: string
  /** where the folder's web app opens */
  app?: { guestPort: number; address: string; localOnly: boolean } | null
}

/** A virtual machine on the server: one of the person's own, or one someone shares with them. */
export interface CloudPort {
  id: string
  name: string
  /** the server's port */
  port: number
  /** the port in the environment it leads to */
  guestPort: number
  kind: 'tcp' | 'http'
  /** tcp: host:port; http: an https:// URL */
  address: string
}

export interface CloudEnv {
  id: string
  name: string
  /** the person's own */
  mine: boolean
  /** its owner's name */
  owner: string
  /** who else works in it */
  access: 'private' | 'everyone' | 'groups'
  /** (for who manages it, with access groups) */
  groupIds?: string[]
  /** may keep it running, share and delete it */
  manage: boolean
  status: 'stopped' | 'starting' | 'running' | 'stopping' | 'failed'
  detail: string | null
  cpus: number
  memoryMib: number
  diskGib: number
  diskUsedBytes: number
  image: string
  keepRunning: boolean
  createdAt: string
  lastUsedAt: string
  startedAt: string | null
  stoppedAt: string | null
  /** since then its owner is asked whether it is still needed */
  noticeAt: string | null
  deleteAt: string | null
  lastError: string | null
  folders: {
    name: string
    path: string
    project: string | null
    projectId: string | null
    chats: boolean
    /** the folder's app port on the server, and where people open it */
    port: number | null
    address: string | null
    /** the port in the environment it leads to */
    guestPort: number
  }[]
  /** more ports leading into it: a database (tcp, passed on as it is) or another web app */
  ports: CloudPort[]
  /** the server has ports for apps, so more can be added */
  portsAvailable: boolean
  /** app addresses work only on the server itself (an SSH tunnel to them) */
  portsLocalOnly: boolean
  runnerVersion: string | null
  /** it runs with an older size than the settings give it: a restart applies them */
  restartToApply: boolean
  /** the size it gets at its next start */
  settingsSize: { cpus: number; memoryMib: number; diskGib: number }
  jobs?: { id: string; command: string }[]
  publicKey?: string | null
}

export interface CloudInfo {
  available: boolean
  config: {
    cpus: number
    memoryMib: number
    diskGib: number
    network: boolean
    approval: 'ask' | 'auto'
    /** with ask: people may choose per project what runs without asking */
    personalAuto: boolean
    idleStopMinutes: number
    noticeAfterDays: number
    deleteAfterDays: number
    allowKeepRunning: boolean
    /** people may share their environments */
    sharing: boolean
    /** how many of one person's may run at once (0: all) */
    maxRunningPerPerson: number
  }
  /** how many environments of their own the person may have */
  maxEnvs: number
  /** the one their chats work in when nothing else is chosen */
  defaultEnvId: string | null
  /** the groups the person can share an environment with */
  groups: { id: string; name: string }[]
  envs: CloudEnv[]
}

/**
 * The environment a chat works in: the first of `wanted` (the chat's, the person's choice for
 * the project, the project's) the person may work in, else their default. As the server does it.
 */
export function chatEnv(info: CloudInfo | undefined, wanted: (string | null | undefined)[]): CloudEnv | undefined {
  const envs = info?.envs ?? []
  for (const id of wanted) {
    const e = id && envs.find((x) => x.id === id)
    if (e) return e
  }
  return envs.find((e) => e.id === info?.defaultEnvId)
}

/** A tool a model ran on the person's computer through Agora Desktop. */
export interface ToolPart {
  type: 'tool'
  id: string
  /** the sub-agent that made the call */
  agent?: string | null
  /** mcp: a tool of one of the organization's MCP servers (run by the server) */
  /** generate: a picture or speech made by another model (`connector`: its name) */
  feature: 'code' | 'browser' | 'connector' | 'mcp' | 'generate' | 'bridge'
  connector: string | null
  tool: string
  input: Record<string, unknown> | null
  /** asking: waits for the person to allow it */
  status: 'asking' | 'running' | 'done' | 'error' | 'denied' | 'blocked' | 'timeout' | 'stopped'
  output?: string
  error?: string | null
  /** images and PDFs the tool showed the model; images kept to be shown have an id (`/api/attachments/{id}`) */
  media?: { name: string; mediaType: string; id?: string }[]
  /** run_command in a cloud environment: the files it changed (read from git before and after it) */
  changes?: CommandChange[]
}

/** A file a command changed: its unified diff (hunks only, maybe cut short). */
export interface CommandChange {
  path: string
  status: 'added' | 'modified' | 'deleted' | 'type'
  add: number
  del: number
  binary: boolean
  diff: string
  truncated: boolean
}

/** An image or a PDF sent with a message (base64). */
export interface AttachmentIn {
  name: string
  mediaType: string
  data: string
  size: number
}

export interface Device {
  id: string
  userId: string
  user: string | null
  name: string
  platform: string | null
  appVersion: string | null
  createdAt: string
  lastSeenAt: string | null
  revokedAt: string | null
  connected: boolean
}

export interface Message {
  id: string
  chatId: string
  parentId: string | null
  role: 'user' | 'assistant'
  content: string
  parts: Part[]
  modelId: string | null
  modelName: string | null
  status: 'complete' | 'streaming' | 'error' | 'stopped'
  error: string | null
  inputTokens: number
  outputTokens: number
  costUsd: number
  durationMs: number | null
  createdAt: string
  /** while it streams: what the model is busy with that doesn't show yet */
  activity?: Activity | null
}

/** Thinking, or writing out a tool call (`chars` of its input so far). */
export type Activity = { kind: 'thinking' } | { kind: 'tool'; tool: string; chars: number } | { kind: 'queued'; ahead: number }

export type StreamEvent =
  | { type: 'start'; userMessage: Message; assistantMessage: Message }
  | { type: 'snapshot'; content: string; parts: Part[]; activity?: Activity | null }
  | { type: 'activity'; activity: Activity | null }
  | { type: 'text'; d: string }
  | { type: 'reasoning'; d: string }
  | { type: 'part'; part: Part }
  | { type: 'done'; message: Message }
  | { type: 'title'; title: string }
  | { type: 'end' }

/** An MCP server of the organization the person may use. */
export interface McpServerInfo {
  id: string
  name: string
  description: string | null
  /** ask: people may choose per project not to be asked; always: they can't */
  approval: 'ask' | 'auto' | 'always'
  /** server: the organization's credentials; token / oauth: each person connects their own */
  auth: 'server' | 'token' | 'oauth'
  /** true for server-wide credentials; for the others, whether this person has connected */
  connected: boolean
  hint: string | null
  connectedAt: string | null
  /** where people create a token (token servers) */
  tokenHelp: string | null
  url: string | null
  /** the models its tools are offered to (empty: all) */
  modelIds: string[]
}

export interface ConnectorInfo {
  id: string
  name: string
  kind: 'wikicraft'
  baseUrl: string
  description: string | null
  connected: boolean
  tokenHint: string | null
  lastUsedAt: string | null
}

export interface Budget {
  limit: number | null
  source: 'user' | 'group' | 'default' | 'none'
  spent: number
}

// ---- formatting helpers ----

export function usd(n: number | null | undefined, digits?: number): string {
  if (n == null) return '—'
  const d = digits ?? (Math.abs(n) >= 100 ? 0 : Math.abs(n) >= 1 ? 2 : Math.abs(n) >= 0.01 ? 3 : 4)
  return `$${n.toLocaleString('en-US', { minimumFractionDigits: Math.min(d, 2), maximumFractionDigits: d })}`
}

/** `1 passage`, `3 passages` */
export function plural(n: number, one: string, many: string = `${one}s`): string {
  return `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`
}

export function num(n: number | null | undefined): string {
  if (n == null) return '—'
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)}B`
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`
  if (n >= 1e4) return `${(n / 1e3).toFixed(1)}k`
  return n.toLocaleString('en-US')
}

export function when(iso: string | null | undefined): string {
  if (!iso) return '—'
  const d = new Date(iso)
  return d.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

export function ago(iso: string | null | undefined): string {
  if (!iso) return 'never'
  const s = (Date.now() - new Date(iso).getTime()) / 1000
  if (s < 60) return 'just now'
  if (s < 3600) return `${Math.floor(s / 60)} min ago`
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`
  if (s < 86400 * 30) return `${Math.floor(s / 86400)} d ago`
  return new Date(iso).toLocaleDateString()
}
