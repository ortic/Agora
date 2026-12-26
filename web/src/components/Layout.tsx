import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { Link, NavLink, useLocation, useNavigate, useParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Cable, CalendarClock, Check, CheckCheck, ChevronDown, ChevronRight, CircleHelp, FolderKanban, LogOut, Menu, MessageSquarePlus, Pencil, Pin, PinOff, Plus, Search, Server, Settings,
  Shield, SlidersHorizontal, Trash2, X,
} from 'lucide-react'
import { api, canAudit, type ChatSummary, type CloudInfo, type Me } from '../api'
import { Avatar } from '../ui'
import { clearChats, dropChat } from '../chatCache'
import { notify, notifying, onNotificationClick } from '../notify'

type Filter = 'new' | 'all' | 'active' | 'unread' | 'pinned' | 'scheduled' | 'noProject'
type Grouping = 'day' | 'project' | 'none'
interface ListPrefs {
  filter: Filter
  group: Grouping
  /** the groups folded away */
  collapsed: string[]
}

const FILTERS: [Filter, string, string][] = [
  ['new', 'Unread & active', 'not read yet, answering or waiting for you'],
  ['all', 'All chats', ''],
  ['active', 'Active', 'answering or waiting for you'],
  ['unread', 'Unread', 'with an answer not opened yet'],
  ['pinned', 'Pinned', ''],
  ['scheduled', 'Scheduled', 'sent on a schedule (/schedule)'],
  ['noProject', 'Without a project', ''],
]
const GROUPINGS: [Grouping, string][] = [
  ['day', 'Day'],
  ['project', 'Project'],
  ['none', "Don't group"],
]

/** How the person likes the chat list (kept in the browser). */
function useListPrefs(): [ListPrefs, (p: ListPrefs) => void] {
  const [prefs, set] = useState<ListPrefs>(() => {
    const d: ListPrefs = { filter: 'new', group: 'day', collapsed: [] }
    try {
      const stored = JSON.parse(localStorage.getItem('agora-chat-list') ?? '{}')
      // kept before 'new' became the default: its 'all' was the old default, not a choice
      if (stored.v !== 2) delete stored.filter
      return { ...d, ...stored }
    } catch {
      return d
    }
  })
  return [
    prefs,
    (p) => {
      localStorage.setItem('agora-chat-list', JSON.stringify({ ...p, v: 2 }))
      set(p)
    },
  ]
}

function keep(c: ChatSummary, f: Filter, waiting: boolean): boolean {
  switch (f) {
    case 'new':
      return c.unread || c.answering || waiting
    case 'active':
      return c.answering || waiting
    case 'unread':
      return c.unread
    case 'pinned':
      return c.pinned
    case 'scheduled':
      return !!c.schedule
    case 'noProject':
      return !c.projectId
    default:
      return true
  }
}

function dayOf(iso: string): string {
  const d = new Date(iso)
  const today = new Date()
  today.setHours(0, 0, 0, 0)
  const days = (today.getTime() - new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()) / 86400000
  if (days <= 0) return 'Today'
  if (days <= 1) return 'Yesterday'
  if (days <= 7) return 'Previous 7 days'
  if (days <= 30) return 'Previous 30 days'
  return d.toLocaleDateString(undefined, { month: 'long', year: 'numeric' })
}

/**
 * The chats in groups of [key, label, chats]: pinned ones first, then by day or by project (in the
 * order of their latest chat, the chats without a project last). The list comes newest first.
 */
function groupChats(chats: ChatSummary[], by: Grouping): [string, string, ChatSummary[]][] {
  const out = new Map<string, [string, string, ChatSummary[]]>()
  const add = (key: string, label: string, c: ChatSummary) => {
    const g = out.get(key)
    if (g) g[2].push(c)
    else out.set(key, [key, label, [c]])
  }
  if (chats.some((c) => c.pinned)) out.set('pinned', ['pinned', 'Pinned', []])
  for (const c of chats) {
    if (c.pinned) add('pinned', 'Pinned', c)
    else if (by === 'day') add(`day:${dayOf(c.updatedAt)}`, dayOf(c.updatedAt), c)
    else if (by === 'project' && c.projectId) add(`project:${c.projectId}`, c.project ?? 'Project', c)
    else if (by === 'project') continue
    else add('all', '', c)
  }
  if (by === 'project') for (const c of chats) if (!c.pinned && !c.projectId) add('project:none', 'No project', c)
  const groups = [...out.values()]
  // without grouping, headings only to set the pinned chats apart
  if (by === 'none' && groups.length === 1) groups[0][1] = ''
  else if (by === 'none') for (const g of groups) if (g[0] === 'all') g[1] = 'Other chats'
  return groups
}

/** On a folded group: whether something in it wants attention. */
function Attention({ items, waiting }: { items: ChatSummary[]; waiting: Set<string> }) {
  if (items.some((c) => waiting.has(c.id))) return <span className="waiting-dot" title="A chat in it waits for you" />
  if (items.some((c) => c.answering)) return <span className="spinner" title="An answer is being written" />
  if (items.some((c) => c.unread)) return <span className="unread-dot" title="New answers" />
  return null
}

/**
 * The list's entries under a filter, each with the chats of sub-agents shown under it (also those
 * of its agents' agents). "Unread & active", "Active" and "Unread" go for every chat by itself:
 * only the agents that match show, and keep the chat above them in the list. Otherwise agents show
 * while one of the family is open, when they want attention, or when a search found them. An agent
 * whose chat isn't in the list (a search that found only the agent, a very long list) is an entry
 * itself. The open chat always stays.
 */
function chatEntries(all: ChatSummary[], filter: Filter, waiting: Set<string>, openId: string | undefined, searching: boolean) {
  const byId = new Map(all.map((c) => [c.id, c]))
  const rootOf = (c: ChatSummary) => {
    for (let depth = 0; depth < 20; depth++) {
      const parent = c.parentId ? byId.get(c.parentId) : undefined
      if (!parent) break
      c = parent
    }
    return c
  }
  const each = filter === 'new' || filter === 'active' || filter === 'unread'
  const open = openId ? byId.get(openId) : undefined
  const family = open && rootOf(open).id
  const wanted = (c: ChatSummary) => searching || keep(c, 'new', waiting.has(c.id))
  const agents = new Map<string, ChatSummary[]>()
  for (const c of all) {
    const root = rootOf(c)
    if (root === c) continue
    if (c.id === openId || (each ? keep(c, filter, waiting.has(c.id)) : root.id === family || wanted(c))) agents.set(root.id, [...(agents.get(root.id) ?? []), c])
  }
  const shown = all.filter((c) => {
    if (rootOf(c) !== c) return false
    if (c.id === family || (each && agents.has(c.id))) return true
    return keep(c, filter, waiting.has(c.id)) && (!c.parentId || wanted(c))
  })
  return { shown, agents }
}

/** The chat list's menu: search, filter, grouping. */
function ChatListMenu({
  prefs,
  setPrefs,
  onSearch,
  unreadCount,
  onMarkAllRead,
}: {
  prefs: ListPrefs
  setPrefs: (p: ListPrefs) => void
  onSearch: () => void
  unreadCount: number
  onMarkAllRead: () => void
}) {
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
  const changed = prefs.filter !== 'new' || prefs.group !== 'day'
  const pick = (p: ListPrefs) => {
    setPrefs(p)
    setOpen(false)
  }
  return (
    <div className="chat-menu" ref={ref}>
      <button
        className={`icon-btn${open ? ' on' : ''}`}
        title="Search, filter and group the chats"
        aria-label="Search, filter and group the chats"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <SlidersHorizontal size={15} />
        {changed && <span className="changed-dot" />}
      </button>
      {open && (
        <div className="menu right chat-list-menu" role="menu">
          <button
            className="menu-item"
            role="menuitem"
            onClick={() => {
              setOpen(false)
              onSearch()
            }}
          >
            <Search size={15} /> <span className="grow">Search</span>
          </button>
          <button
            className="menu-item"
            role="menuitem"
            disabled={unreadCount === 0}
            onClick={() => {
              setOpen(false)
              onMarkAllRead()
            }}
          >
            <CheckCheck size={15} /> <span className="grow">Mark all as read</span>
            {unreadCount > 0 && <span className="sub">{unreadCount}</span>}
          </button>
          <div className="menu-label">Show</div>
          {FILTERS.map(([f, label, sub]) => (
            <button key={f} className="menu-item" role="menuitemradio" aria-checked={prefs.filter === f} onClick={() => pick({ ...prefs, filter: f })}>
              <span className="check">{prefs.filter === f && <Check size={14} />}</span>
              <span className="grow">
                {label}
                {sub && <div className="sub">{sub}</div>}
              </span>
            </button>
          ))}
          <div className="menu-label">Group by</div>
          {GROUPINGS.map(([g, label]) => (
            <button key={g} className="menu-item" role="menuitemradio" aria-checked={prefs.group === g} onClick={() => pick({ ...prefs, group: g })}>
              <span className="check">{prefs.group === g && <Check size={14} />}</span>
              <span className="grow">{label}</span>
            </button>
          ))}
          {prefs.collapsed.length > 0 && (
            <button className="menu-item" role="menuitem" onClick={() => pick({ ...prefs, collapsed: [] })}>
              <span className="check" />
              <span className="grow">Unfold all groups</span>
            </button>
          )}
        </div>
      )}
    </div>
  )
}

export function Layout({ me, children }: { me: Me; children: ReactNode }) {
  const [q, setQ] = useState('')
  const [navOpen, setNavOpen] = useState(false)
  const location = useLocation()
  const qc = useQueryClient()
  const chats = useQuery({
    queryKey: ['chats', q],
    queryFn: () => api.get<ChatSummary[]>(`/chats?agents=true${q.trim() ? `&q=${encodeURIComponent(q.trim())}` : ''}`),
    placeholderData: (prev) => prev,
    // answers go on without the browser: follow them closely while some are being written
    refetchInterval: (query) => (query.state.data?.some((c) => c.answering) ? 3000 : 30000),
  })
  const [prefs, setPrefs] = useListPrefs()
  const [searchOpen, setSearchOpen] = useState(false)
  const showSearch = searchOpen || q !== ''
  const markAllRead = useMutation({
    mutationFn: () => api.post('/chats/read'),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['chats'] }),
  })
  const logout = useMutation({
    mutationFn: () => api.post('/auth/logout'),
    onSuccess: async () => {
      qc.clear()
      await clearChats()
      window.location.href = '/'
    },
  })
  const user = me.user!
  const cloud = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud'), staleTime: 60_000 })
  // chats with a call waiting for the person to allow it (also while the tab is in the background)
  const waitingQuery = useQuery({
    queryKey: ['chats-waiting'],
    queryFn: () => api.get<{ chats: string[] }>('/chats/waiting'),
    refetchInterval: 4000,
    refetchIntervalInBackground: true,
  })
  const waiting = useMemo(() => new Set(waitingQuery.data?.chats ?? []), [waitingQuery.data])
  // the open chat stays in the list (it is read as soon as it's open); a search looks through all chats
  const openId = location.pathname.match(/^\/c\/([^/]+)/)?.[1]
  const filter = q && prefs.filter === 'new' ? 'all' : prefs.filter
  const { shown, agents } = useMemo(() => chatEntries(chats.data ?? [], filter, waiting, openId, q.trim() !== ''), [chats.data, filter, waiting, openId, q])
  const newCount = chats.data?.filter((c) => keep(c, 'new', waiting.has(c.id))).length ?? 0
  const groups = useMemo(() => groupChats(shown, prefs.group), [shown, prefs.group])
  const unreadCount = chats.data?.filter((c) => c.unread).length ?? 0
  useEffect(() => {
    const base = document.title.replace(/^\(\d+\) /, '')
    document.title = waiting.size ? `(${waiting.size}) ${base}` : base
  }, [waiting])
  useWaitingNotifications(waitingQuery.data ? waiting : null, chats.data)
  return (
    <div className={`shell${navOpen ? ' nav-open' : ''}`} onClick={(e) => navOpen && (e.target as HTMLElement).closest('a') && setNavOpen(false)}>
      <aside className="sidebar" aria-label="Chats">
        <div className="sidebar-top">
          <Link to="/" className="brand" style={{ color: 'inherit', textDecoration: 'none' }}>
            <img src="/favicon.svg" alt="" />
            <span>{me.organization}</span>
          </Link>
          <Link to="/" className="btn" style={{ justifyContent: 'flex-start' }}>
            <MessageSquarePlus size={16} /> New chat
          </Link>
          {/* (it lives in the settings; here only while an environment needs an answer) */}
          {cloud.data?.envs.some((e) => e.noticeAt && e.mine) && (
            <NavLink to="/cloud" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
              <Server size={16} /> Cloud environments
              <span className="badge warn" style={{ marginLeft: 'auto' }} title="An environment hasn't been used for long: is it still needed?">!</span>
            </NavLink>
          )}
        </div>
        <div className="chat-head">
          <div className="chat-tabs grow" role="tablist" aria-label="Which chats">
            {(['new', 'all'] as const).map((f) => (
              <button
                key={f}
                role="tab"
                aria-selected={prefs.filter === f}
                className={prefs.filter === f ? 'on' : ''}
                title={f === 'new' ? 'Chats not read yet, answering or waiting for you' : 'All chats'}
                onClick={() => setPrefs({ ...prefs, filter: f })}
              >
                {f === 'new' ? 'Unread & active' : 'All'}
                {f === 'new' && newCount > 0 && <span className="count">{newCount}</span>}
              </button>
            ))}
          </div>
          <ChatListMenu
            prefs={prefs}
            setPrefs={setPrefs}
            onSearch={() => setSearchOpen(true)}
            unreadCount={unreadCount}
            onMarkAllRead={() => markAllRead.mutate()}
          />
        </div>
        {showSearch && (
          <div className="sidebar-search">
            <Search size={15} />
            <input
              className="input"
              autoFocus
              placeholder="Search chats"
              value={q}
              onChange={(e) => setQ(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') {
                  setQ('')
                  setSearchOpen(false)
                }
              }}
              aria-label="Search chats"
            />
            <button
              className="icon-btn"
              title="Close the search"
              aria-label="Close the search"
              onClick={() => {
                setQ('')
                setSearchOpen(false)
              }}
            >
              <X size={14} />
            </button>
          </div>
        )}
        {prefs.filter !== 'all' && prefs.filter !== 'new' && (
          <div className="chat-filter-chip">
            <span className="grow">Showing: {FILTERS.find((f) => f[0] === prefs.filter)?.[1]}</span>
            <button className="icon-btn" title="Show all chats" aria-label="Show all chats" onClick={() => setPrefs({ ...prefs, filter: 'all' })}>
              <X size={13} />
            </button>
          </div>
        )}
        <nav className="chat-list" aria-label="Chat list">
          {groups.map(([key, label, items]) => {
            // (a search shows all it finds)
            const collapsed = !q && prefs.collapsed.includes(key)
            // a project's group: a new chat can be started in it from its heading
            const projectId = key.startsWith('project:') && key !== 'project:none' ? key.slice('project:'.length) : null
            const toggle = () =>
              setPrefs({ ...prefs, collapsed: collapsed ? prefs.collapsed.filter((k) => k !== key) : [...prefs.collapsed, key] })
            return (
              <div key={key}>
                {label && (
                  <div className="chat-group" onClick={toggle}>
                    <button className="chat-group-toggle" aria-expanded={!collapsed}>
                      {collapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                      <span className="grow">{label}</span>
                      {collapsed && <Attention items={items.flatMap((c) => [c, ...(agents.get(c.id) ?? [])])} waiting={waiting} />}
                    </button>
                    {projectId && (
                      <Link
                        to={`/?project=${projectId}`}
                        className="icon-btn new-in-group"
                        title={`New chat in ${label}`}
                        aria-label={`New chat in ${label}`}
                        onClick={(e) => e.stopPropagation()}
                      >
                        <Plus size={13} />
                      </Link>
                    )}
                    <span className="count">{items.length}</span>
                  </div>
                )}
                {!collapsed &&
                  items.flatMap((c) => [
                    <ChatItem key={c.id} chat={c} waiting={waiting.has(c.id)} showProject={prefs.group !== 'project'} />,
                    ...(agents.get(c.id) ?? []).map((a) => <ChatItem key={a.id} chat={a} waiting={waiting.has(a.id)} showProject={false} sub />),
                  ])}
              </div>
            )
          })}
          {chats.data && shown.length === 0 && (
            <div className="faint" style={{ padding: '16px 8px', fontSize: 13 }}>
              {q ? (
                'No chats found.'
              ) : filter === 'new' && chats.data.length > 0 ? (
                <>
                  Nothing unread or active.{' '}
                  <button className="link-btn" onClick={() => setPrefs({ ...prefs, filter: 'all' })}>
                    Show all chats
                  </button>
                </>
              ) : filter !== 'all' && chats.data.length > 0 ? (
                'No chats match the filter.'
              ) : (
                'Your chats show up here.'
              )}
            </div>
          )}
        </nav>
        <div className="sidebar-foot">
          <NavLink to="/connectors" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
            <Cable size={16} /> Connectors
          </NavLink>
          <NavLink to="/projects" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
            <FolderKanban size={16} /> Projects
          </NavLink>
          {canAudit(user) && (
            <NavLink to="/admin" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
              <Shield size={16} /> Administration
            </NavLink>
          )}
          <NavLink to="/settings" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
            <Settings size={16} /> Settings & usage
          </NavLink>
          <NavLink to="/help" className={({ isActive }) => `nav-link${isActive ? ' active' : ''}`}>
            <CircleHelp size={16} /> Help
          </NavLink>
          <div className="user-chip">
            <Avatar name={user.name} />
            <div className="grow" style={{ minWidth: 0 }}>
              <div style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{user.name}</div>
              <div className="faint" style={{ fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{user.email}</div>
            </div>
            <button className="icon-btn" title="Sign out" aria-label="Sign out" onClick={() => logout.mutate()}>
              <LogOut size={16} />
            </button>
          </div>
        </div>
      </aside>
      <main className="main">
        <div className="mobile-bar">
          <button
            className="icon-btn menu-btn"
            aria-label={waiting.size ? `Open the chat list (${waiting.size} waiting for you)` : 'Open the chat list'}
            onClick={() => setNavOpen(true)}
          >
            <Menu size={18} />
            {waiting.size > 0 && <span className="waiting-dot" />}
          </button>
          <span className="grow" style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{me.organization}</span>
          <Link to="/" className="icon-btn" title="New chat" aria-label="New chat">
            <Plus size={19} />
          </Link>
        </div>
        {children}
      </main>
      {navOpen && <div style={{ position: 'fixed', inset: 0, zIndex: 35 }} onClick={() => setNavOpen(false)} key={location.pathname} />}
    </div>
  )
}

/**
 * A notification of the browser for each chat that starts waiting for the person, when they
 * turned them on (not for the chat they are looking at, nor for what waited already when the
 * page loaded).
 */
function useWaitingNotifications(waiting: Set<string> | null, chats: ChatSummary[] | undefined) {
  const navigate = useNavigate()
  const seen = useRef<Set<string> | null>(null)
  const titles = useRef(chats)
  titles.current = chats
  useEffect(() => onNotificationClick((url) => navigate(url)), [navigate])
  useEffect(() => {
    if (!waiting) return
    const before = seen.current
    seen.current = waiting
    if (!before || !notifying()) return
    for (const id of waiting) {
      if (before.has(id)) continue
      if (document.visibilityState === 'visible' && document.hasFocus() && window.location.pathname === `/c/${id}`) continue
      const title = titles.current?.find((c) => c.id === id)?.title
      notify(
        title ? `Waiting for you: ${title}` : 'A chat is waiting for you',
        'The model wants to run something and needs your OK.',
        `/c/${id}`,
        `agora-waiting-${id}`,
        (url) => navigate(url),
      )
    }
  }, [waiting, navigate])
}

function scheduleTitle(s: NonNullable<ChatSummary['schedule']>): string {
  const next = new Date(s.next).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' })
  return `Scheduled ${s.label}, next ${next}${s.lastError ? `. Last time: ${s.lastError}` : ''}`
}

function ChatItem({ chat, waiting, showProject, sub }: { chat: ChatSummary; waiting: boolean; showProject: boolean; /** a sub-agent's chat, under the chat that started it */ sub?: boolean }) {
  const { id } = useParams()
  const active = location.pathname === `/c/${chat.id}` || id === chat.id
  const [editing, setEditing] = useState(false)
  const [title, setTitle] = useState(chat.title)
  const qc = useQueryClient()
  const navigate = useNavigate()
  const update = useMutation({
    mutationFn: (b: { title?: string; pinned?: boolean }) => api.patch(`/chats/${chat.id}`, b),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['chats'] }),
  })
  const remove = useMutation({
    mutationFn: () => api.del(`/chats/${chat.id}`),
    onSuccess: () => {
      dropChat(chat.id)
      qc.invalidateQueries({ queryKey: ['chats'] })
      if (active) navigate('/')
    },
  })
  if (editing) {
    return (
      <div className="chat-item active">
        <input
          autoFocus
          value={title}
          aria-label="Chat title"
          onChange={(e) => setTitle(e.target.value)}
          onBlur={() => {
            setEditing(false)
            if (title.trim() && title !== chat.title) update.mutate({ title })
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') (e.target as HTMLInputElement).blur()
            if (e.key === 'Escape') {
              setTitle(chat.title)
              setEditing(false)
            }
          }}
        />
      </div>
    )
  }
  return (
    <Link
      to={`/c/${chat.id}`}
      className={`chat-item${sub ? ' sub' : ''}${active ? ' active' : ''}${waiting ? ' waiting' : chat.answering ? ' answering' : chat.unread ? ' unread' : chat.schedule ? ' scheduled' : ' quiet'}`}
      aria-current={active ? 'page' : undefined}
      title={waiting ? 'Waiting for you: the model wants to run something' : chat.answering ? (sub ? 'A sub-agent at work' : 'Answering…') : chat.unread ? 'New answer' : chat.schedule ? scheduleTitle(chat.schedule) : sub ? 'The chat of a sub-agent' : undefined}
    >
      {waiting ? (
        <span className="waiting-dot" aria-label="Waiting for you" />
      ) : chat.answering ? (
        <span className="spinner" aria-label="Answering" />
      ) : (
        chat.unread && !active && <span className="unread-dot" aria-label="New answer" />
      )}
      {chat.schedule && !waiting && !chat.answering && (
        <CalendarClock size={13} className={`schedule-icon${chat.schedule.lastError ? ' failed' : ''}`} aria-label={scheduleTitle(chat.schedule)} />
      )}
      <span className="title">{chat.title}</span>
      {showProject && chat.project && <span className="project-tag" title={`In the project ${chat.project}`}>{chat.project}</span>}
      <span className="actions" onClick={(e) => e.preventDefault()}>
        {!sub && (
          <button className="icon-btn" title={chat.pinned ? 'Unpin' : 'Pin'} aria-label={chat.pinned ? 'Unpin' : 'Pin'} onClick={() => update.mutate({ pinned: !chat.pinned })}>
            {chat.pinned ? <PinOff size={14} /> : <Pin size={14} />}
          </button>
        )}
        <button className="icon-btn" title="Rename" aria-label="Rename" onClick={() => setEditing(true)}>
          <Pencil size={14} />
        </button>
        <button
          className="icon-btn"
          title="Delete"
          aria-label="Delete"
          onClick={() => {
            const ask = chat.schedule
              ? `“${chat.title}” is a scheduled task (${chat.schedule.label}). Delete it? Its prompt will no longer be sent.`
              : `Delete “${chat.title}”?`
            if (confirm(ask)) remove.mutate()
          }}
        >
          <Trash2 size={14} />
        </button>
      </span>
    </Link>
  )
}
