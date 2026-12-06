import { useEffect, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ChevronRight, KeyRound, Server, Trash2 } from 'lucide-react'
import { Link } from 'react-router-dom'
import { type Device } from '../api'
import { ago, api, num, usd, type Budget, type CloudInfo, type Me } from '../api'
import { gib, StatusBadge } from './Cloud'
import { applyTheme, Bars, CopyButton, Dialog, ErrorText, getTheme, Meter, type Theme } from '../ui'
import { Connections, McpConnections } from '../components/Connections'
import { disableNotifications, enableNotifications, notifying, notifyProblem, useNotifyPrefs } from '../notify'
import { LANGUAGES, getSpeechPrefs, localVoices, read, setSpeechPrefs, stopReading, useReading } from '../speech'

interface MyUsage {
  budget: Budget
  models: { model: string; requests: number; inputTokens: number; outputTokens: number; costUsd: number }[]
  days: { day: string; costUsd: number; requests: number }[]
}

interface Token {
  id: string
  name: string
  createdAt: string
  expiresAt: string | null
  lastUsedAt: string | null
}

export function SettingsPage({ me }: { me: Me }) {
  const usage = useQuery({ queryKey: ['my-usage'], queryFn: () => api.get<MyUsage>('/me/usage') })
  const [theme, setTheme] = useState<Theme>(getTheme())
  const u = usage.data
  const days = lastDays(30, u?.days ?? [])
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="page-head">
          <div>
            <h1>Settings & usage</h1>
            <div className="muted">
              {me.user!.name} · {me.user!.email} · {me.user!.role}
            </div>
          </div>
        </div>

        <h2>This month</h2>
        <div className="stats">
          <div className="stat">
            <div className="label">Spent</div>
            <div className="value">{usd(u?.budget.spent ?? 0, 2)}</div>
            <div className="sub">{u?.budget.limit != null ? `of ${usd(u.budget.limit, 2)} budget (${u.budget.source})` : 'no budget limit'}</div>
            {u && <div style={{ marginTop: 8 }}><Meter value={u.budget.spent} max={u.budget.limit} /></div>}
          </div>
          <div className="stat">
            <div className="label">Requests</div>
            <div className="value">{num(u?.models.reduce((a, m) => a + m.requests, 0) ?? 0)}</div>
          </div>
          <div className="stat">
            <div className="label">Tokens</div>
            <div className="value">{num(u?.models.reduce((a, m) => a + m.inputTokens + m.outputTokens, 0) ?? 0)}</div>
          </div>
        </div>
        <div className="card" style={{ marginBottom: 16 }}>
          <div className="muted" style={{ fontSize: 13 }}>Cost per day, last 30 days</div>
          <Bars values={days.map((d) => d.costUsd)} labels={days.map((d) => d.day)} format={(n) => usd(n)} />
        </div>
        {u && u.models.length > 0 && (
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th>Model</th>
                  <th className="num">Requests</th>
                  <th className="num">Input tokens</th>
                  <th className="num">Output tokens</th>
                  <th className="num">Cost</th>
                </tr>
              </thead>
              <tbody>
                {u.models.map((m) => (
                  <tr key={m.model}>
                    <td>{m.model}</td>
                    <td className="num">{num(m.requests)}</td>
                    <td className="num">{num(m.inputTokens)}</td>
                    <td className="num">{num(m.outputTokens)}</td>
                    <td className="num">{usd(m.costUsd)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <CloudSummary />

        <Connections />

        <McpConnections />

        <Devices show={me.desktop} />

        <Tokens />

        <SpeechSettings me={me} />

        <NotificationSettings />

        <h2>Appearance</h2>
        <div className="row">
          {(['system', 'light', 'dark'] as Theme[]).map((t) => (
            <label key={t} className="check" style={{ marginBottom: 0 }}>
              <input
                type="radio"
                name="theme"
                checked={theme === t}
                onChange={() => {
                  setTheme(t)
                  applyTheme(t)
                }}
              />
              {t === 'system' ? 'Like the system' : t === 'light' ? 'Light' : 'Dark'}
            </label>
          ))}
        </div>
      </div>
    </div>
  )
}

/** Notifications of the browser when a chat waits for the person (kept in this browser). */
function NotificationSettings() {
  const prefs = useNotifyPrefs()
  const [problem, setProblem] = useState<string | null>(notifyProblem)
  const on = prefs.waiting && !problem && notifying()
  return (
    <>
      <h2>Notifications</h2>
      <label className="check">
        <input
          type="checkbox"
          checked={on}
          disabled={!!problem && !prefs.waiting}
          onChange={async (e) => {
            if (!e.target.checked) return disableNotifications()
            if (!(await enableNotifications())) setProblem(notifyProblem() ?? "The browser didn't allow notifications.")
          }}
        />
        Notify me when a chat waits for me (the model wants to run something and needs my OK)
      </label>
      <p className="faint" style={{ marginTop: 0, fontSize: 13 }}>
        In this browser, while Agora is open in a tab (also in the background). {problem}
      </p>
    </>
  )
}

/** The last `n` days, with zeros for days without usage. */
/** The person's cloud environment in a line, with the way to its page. */
function CloudSummary() {
  const cloud = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud'), staleTime: 60_000 })
  const d = cloud.data
  if (!d || (!d.available && d.envs.length === 0)) return null
  const mine = d.envs.filter((e) => e.mine)
  const own = mine.find((e) => e.id === d.defaultEnvId) ?? mine[0]
  const more = mine.length - (own ? 1 : 0)
  const shared = d.envs.length - mine.length
  return (
    <>
      <h2>Cloud environments</h2>
      <Link to="/cloud" className="card row" style={{ gap: 10, alignItems: 'center', color: 'inherit', textDecoration: 'none', marginBottom: 16 }}>
        <Server size={18} />
        <div className="grow">
          {own ? (
            <>
              <b>{own.name}</b> <StatusBadge env={own} />
              {own.restartToApply && <span className="badge warn" style={{ marginLeft: 6 }}>restart to apply new size</span>}
              {own.noticeAt && <span className="badge warn" style={{ marginLeft: 6 }}>is it still needed?</span>}
              <div className="faint" style={{ fontSize: 13 }}>
                {own.cpus} processors · {gib(own.memoryMib * 1024 ** 2)} memory · {gib(own.diskUsedBytes)} of {own.diskGib} GiB used
                {more > 0 && ` · ${more} more of yours`}
                {shared > 0 && ` · ${shared} shared with you`}
              </div>
            </>
          ) : (
            <>
              <b>No environment yet</b>
              <div className="faint" style={{ fontSize: 13 }}>
                It is made the first time a chat works on the server (Server in the message box).
                {shared > 0 && ` ${shared} shared with you.`}
              </div>
            </>
          )}
        </div>
        <ChevronRight size={18} className="faint" />
      </Link>
    </>
  )
}

export function lastDays<T extends { day: string }>(n: number, rows: (T & { costUsd: number })[]): { day: string; costUsd: number }[] {
  const by = new Map(rows.map((r) => [r.day, r.costUsd]))
  const out = []
  for (let i = n - 1; i >= 0; i--) {
    const d = new Date(Date.now() - i * 86400000).toISOString().slice(0, 10)
    out.push({ day: d, costUsd: by.get(d) ?? 0 })
  }
  return out
}

/** Computers signed in with Agora Desktop. */
function Devices({ show }: { show: boolean }) {
  const qc = useQueryClient()
  const devices = useQuery({ queryKey: ['my-devices'], queryFn: () => api.get<Device[]>('/me/devices') })
  const remove = useMutation({ mutationFn: (id: string) => api.del(`/me/devices/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: ['my-devices'] }) })
  const rows = (devices.data ?? []).filter((d) => !d.revokedAt)
  if (!show && rows.length === 0) return null
  return (
    <>
      <h2>Devices</h2>
      <p className="muted" style={{ marginTop: 0 }}>
        Computers signed in with Agora Desktop. There, models can work with what your organization allows: code in dev containers, a browser, local connectors.
      </p>
      <div className="table-wrap">
        <table className="data">
          <tbody>
            {rows.map((d) => (
              <tr key={d.id}>
                <td>
                  <strong>{d.name}</strong> {d.connected && <span className="badge accent">connected</span>}
                  <div className="faint" style={{ fontSize: 12.5 }}>{[d.platform, d.appVersion && `version ${d.appVersion}`].filter(Boolean).join(' · ')}</div>
                </td>
                <td className="faint">signed in {ago(d.createdAt)}{d.lastSeenAt ? ` · last seen ${ago(d.lastSeenAt)}` : ''}</td>
                <td style={{ textAlign: 'right' }}>
                  <button className="btn small ghost" disabled={remove.isPending} onClick={() => confirm(`Sign ${d.name} out? The app there has to be signed in again.`) && remove.mutate(d.id)}>Sign out</button>
                </td>
              </tr>
            ))}
            {rows.length === 0 && <tr><td className="empty">No devices. Start Agora Desktop on your computer and sign in from there.</td></tr>}
          </tbody>
        </table>
      </div>
      <ErrorText error={remove.error} />
    </>
  )
}

function Tokens() {
  const qc = useQueryClient()
  const tokens = useQuery({ queryKey: ['tokens'], queryFn: () => api.get<Token[]>('/me/tokens') })
  const [creating, setCreating] = useState(false)
  const [name, setName] = useState('')
  const [days, setDays] = useState('90')
  const [created, setCreated] = useState<string | null>(null)
  const create = useMutation({
    mutationFn: () => api.post<{ token: string }>('/me/tokens', { name, expiresInDays: days ? Number(days) : null }),
    onSuccess: (r) => {
      setCreated(r.token)
      setCreating(false)
      setName('')
      qc.invalidateQueries({ queryKey: ['tokens'] })
    },
  })
  const remove = useMutation({ mutationFn: (id: string) => api.del(`/me/tokens/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: ['tokens'] }) })
  const base = `${window.location.origin}/api/v1`
  return (
    <>
      <h2>API tokens</h2>
      <p className="muted" style={{ marginTop: 0 }}>
        Use the models from your own tools and scripts with any OpenAI-compatible client. Base URL <code>{base}</code>. Your budget applies, and every call is
        logged like a chat.
      </p>
      <div className="table-wrap" style={{ marginBottom: 10 }}>
        <table className="data">
          <thead>
            <tr>
              <th>Name</th>
              <th>Created</th>
              <th>Expires</th>
              <th>Last used</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {tokens.data?.map((t) => (
              <tr key={t.id}>
                <td>
                  <KeyRound size={13} style={{ verticalAlign: -2, marginRight: 6 }} />
                  {t.name}
                </td>
                <td>{ago(t.createdAt)}</td>
                <td>{t.expiresAt ? new Date(t.expiresAt).toLocaleDateString() : 'never'}</td>
                <td>{ago(t.lastUsedAt)}</td>
                <td style={{ textAlign: 'right' }}>
                  <button className="icon-btn" aria-label={`Delete ${t.name}`} onClick={() => confirm(`Delete the token “${t.name}”?`) && remove.mutate(t.id)}>
                    <Trash2 size={15} />
                  </button>
                </td>
              </tr>
            ))}
            {tokens.data?.length === 0 && (
              <tr>
                <td colSpan={5} className="empty">No tokens yet.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <button className="btn" onClick={() => setCreating(true)}>New token</button>
      {creating && (
        <Dialog title="New API token" onClose={() => setCreating(false)}>
          <label className="field">
            <span>Name</span>
            <input className="input" value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. VS Code" autoFocus />
          </label>
          <label className="field">
            <span>Expires after</span>
            <select className="input" value={days} onChange={(e) => setDays(e.target.value)}>
              <option value="30">30 days</option>
              <option value="90">90 days</option>
              <option value="365">1 year</option>
              <option value="">Never</option>
            </select>
          </label>
          <ErrorText error={create.error} />
          <div className="actions">
            <button className="btn" onClick={() => setCreating(false)}>Cancel</button>
            <button className="btn primary" disabled={!name.trim() || create.isPending} onClick={() => create.mutate()}>Create</button>
          </div>
        </Dialog>
      )}
      {created && (
        <Dialog title="Your new token" onClose={() => setCreated(null)}>
          <p>Copy it now: it isn't shown again.</p>
          <div className="row">
            <div className="token-once grow">{created}</div>
            <CopyButton text={created} />
          </div>
          <pre className="json" style={{ marginTop: 14 }}>{`curl ${base}/chat/completions \\
  -H "Authorization: Bearer ${created.slice(0, 8)}…" \\
  -H "Content-Type: application/json" \\
  -d '{"model": "<model>", "messages": [{"role": "user", "content": "Hello"}]}'`}</pre>
          <div className="actions">
            <button className="btn primary" onClick={() => setCreated(null)}>Done</button>
          </div>
        </Dialog>
      )}
    </>
  )
}

/** Dictation and reading aloud: the person's own choices, kept in this browser. */
function SpeechSettings({ me }: { me: Me }) {
  const { input, output } = me.speech
  const [prefs, setPrefs] = useState(getSpeechPrefs())
  const change = (p: Parameters<typeof setSpeechPrefs>[0]) => setPrefs(setSpeechPrefs(p))
  // the computer's voices arrive after the page
  const [own, setOwn] = useState<SpeechSynthesisVoice[]>(localVoices())
  useEffect(() => {
    if (output !== 'browser' || !('speechSynthesis' in window)) return
    const load = () => setOwn(localVoices())
    load()
    window.speechSynthesis.addEventListener('voiceschanged', load)
    return () => window.speechSynthesis.removeEventListener('voiceschanged', load)
  }, [output])
  const reading = useReading()
  useEffect(() => stopReading, [])
  if (input === 'off' && output === 'off') return null
  const sample = (prefs.language ?? navigator.language).startsWith('de') ? 'So klingen die Antworten, wenn sie vorgelesen werden.' : 'This is how answers sound when they are read aloud.'
  const testing = reading.id === 'sample'
  return (
    <>
      <h2>Speech</h2>
      <p className="muted" style={{ marginTop: -4 }}>
        {input === 'off' ? 'Answers can be read aloud: the speaker under an answer.' : output === 'off' ? 'You can dictate messages: the microphone in the message box.' : 'Dictate messages with the microphone in the message box; the speaker under an answer reads it aloud.'}
        {input === 'browser' && ' Your browser recognizes the speech; depending on the browser, the audio goes to its maker for that.'}
      </p>
      <div className="two-col">
        <label className="field">
          <span>Language you speak and listen in</span>
          <select className="input" value={prefs.language ?? ''} onChange={(e) => change({ language: e.target.value || null })}>
            <option value="">{input === 'provider' ? 'Recognized automatically' : `The browser's (${navigator.language})`}</option>
            {LANGUAGES.map(([code, name]) => <option key={code} value={code}>{name}</option>)}
          </select>
        </label>
        {output !== 'off' && (
          <label className="field">
            <span>Voice</span>
            {output === 'provider' ? (
              <select className="input" value={prefs.voice ?? ''} onChange={(e) => change({ voice: e.target.value || null })}>
                {me.speech.voices.map((v, i) => <option key={v} value={i === 0 ? '' : v}>{v}</option>)}
              </select>
            ) : (
              <select className="input" value={prefs.browserVoice ?? ''} onChange={(e) => change({ browserVoice: e.target.value || null })}>
                <option value="">Fitting the language</option>
                {own.map((v) => <option key={v.name} value={v.name}>{v.name} ({v.lang})</option>)}
              </select>
            )}
            {output === 'browser' && own.length === 0 && <div className="hint">This browser has no voices of its own. Install one in your system's settings.</div>}
          </label>
        )}
      </div>
      {output !== 'off' && (
        <label className="check">
          <input type="checkbox" checked={prefs.autoRead} onChange={(e) => change({ autoRead: e.target.checked })} />
          Read every answer aloud when it is finished
        </label>
      )}
      {input !== 'off' && (
        <label className="check">
          <input type="checkbox" checked={prefs.autoSend} onChange={(e) => change({ autoSend: e.target.checked })} />
          Send what I dictate right away, without checking the text first
        </label>
      )}
      {input !== 'off' && (
        <>
          <label className="check">
            <input type="checkbox" checked={prefs.handsFree} onChange={(e) => change({ handsFree: e.target.checked })} />
            Hands-free conversations: a button beside the microphone
          </label>
          {prefs.handsFree && (
            <>
              <p className="muted" style={{ marginBottom: 4 }}>
                Speak, pause, and it is sent; the answer is read aloud{output === 'off' ? ' (reading aloud is off here)' : ''}, then it listens again, without touching the screen. It ends when you press the button again or nobody speaks for a while.
              </p>
              <label className="field" style={{ maxWidth: 320 }}>
                <span>Pause that ends what you say</span>
                <select className="input" value={String(prefs.pause)} onChange={(e) => change({ pause: Number(e.target.value) })}>
                  {[1, 1.5, 2, 3, 4].map((s) => <option key={s} value={String(s)}>{s} seconds</option>)}
                </select>
              </label>
            </>
          )}
        </>
      )}
      {output !== 'off' && (
        <div className="row" style={{ marginTop: 4 }}>
          <button className="btn small" onClick={() => (testing && reading.state !== 'idle' ? stopReading() : read(output, 'sample', sample, null))}>
            {testing && reading.state !== 'idle' ? 'Stop' : 'Listen to the voice'}
          </button>
          {testing && reading.error && <span className="error-text" style={{ fontSize: 13 }}>{reading.error}</span>}
        </div>
      )}
    </>
  )
}
