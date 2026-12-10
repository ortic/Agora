import { useState } from 'react'
import { Link } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ArrowDown, ArrowUp, Inbox, Mail, Plus, Webhook, X } from 'lucide-react'
import { ago, api, plural, type ModelInfo, type ProjectSummary } from '../api'
import { CopyButton, Dialog, ErrorText } from '../ui'

type Security = 'tls' | 'starttls' | 'plain'
type Kind = 'mail' | 'mail_listener' | 'http'
/** what a listener's rule does with the mail it fits */
type Access = 'ignore' | 'inform' | 'instruct' | 'act'

interface Rule {
  /** addresses and domains, comma-separated */
  from: string | null
  /** words, comma-separated */
  subject: string | null
  /** null: the listener's project */
  projectId: string | null
  access: Access
}

const ACCESS: { value: Access; label: string; hint: string }[] = [
  { value: 'inform', label: 'Information', hint: 'The model does what your instructions say with it; the mail itself can\'t instruct it.' },
  { value: 'instruct', label: 'Instructions', hint: 'The model does what the sender asks and can answer them; sending or changing mail waits for your confirmation.' },
  { value: 'act', label: 'Act (write)', hint: 'Like the above, and without asking you (as far as the mailbox allows) the model answers their mail, sends mail to the senders and domains of the rule, files mail and saves drafts. Mail to anyone else still waits for your confirmation.' },
  { value: 'ignore', label: 'Ignore', hint: 'Not handed to a chat.' },
]

interface Endpoint {
  host: string
  port: number | null
  security: Security
}

interface MailConfig {
  address: string
  displayName: string | null
  username: string | null
  imap: Endpoint
  smtp: Endpoint
  allow: ('send' | 'modify' | 'delete')[]
  ask: boolean
  /** a mail listener: the mailbox it listens to */
  mailboxId: string | null
  from: string | null
  subject: string | null
  modelId: string | null
  /** listeners: the project of the chat what arrives goes to */
  projectId: string | null
  /** a mail listener: the first that fits a message decides where it goes */
  rules: Rule[]
  /** a mail listener: what happens to mail no rule fits */
  others: 'inform' | 'ignore'
}

interface Connector {
  id: string
  kind: Kind
  name: string
  enabled: boolean
  config: Partial<MailConfig>
  prompt: string
  hasSecret: boolean
  tokenHint: string | null
  url: string | null
  chatId: string | null
  /** a listener's chats in projects (its own, outside projects, is chatId) */
  projectChats: { projectId: string; project: string; chatId: string }[]
  events: number
  lastEventAt: string | null
  lastError: string | null
  waiting: number
  /** how models name the mailbox */
  account: string | null
  listening: { state: string; error: string | null } | null
}

interface Listing {
  allowed: boolean
  connectors: Connector[]
}

/** The servers of well-known mail providers, by the address's domain. */
const PROVIDERS: Record<string, { imap: string; smtp: string; smtpPort?: number; smtpSecurity?: Security; note?: string }> = {
  'gmail.com': { imap: 'imap.gmail.com', smtp: 'smtp.gmail.com', note: 'Gmail needs an app password (Google account → Security → 2-Step Verification → App passwords).' },
  'googlemail.com': { imap: 'imap.gmail.com', smtp: 'smtp.gmail.com', note: 'Gmail needs an app password (Google account → Security → 2-Step Verification → App passwords).' },
  'icloud.com': { imap: 'imap.mail.me.com', smtp: 'smtp.mail.me.com', smtpPort: 587, smtpSecurity: 'starttls', note: 'iCloud needs an app-specific password (account.apple.com → Sign-In and Security).' },
  'me.com': { imap: 'imap.mail.me.com', smtp: 'smtp.mail.me.com', smtpPort: 587, smtpSecurity: 'starttls', note: 'iCloud needs an app-specific password (account.apple.com → Sign-In and Security).' },
  'yahoo.com': { imap: 'imap.mail.yahoo.com', smtp: 'smtp.mail.yahoo.com', note: 'Yahoo needs an app password (Account security → Generate app password).' },
  'fastmail.com': { imap: 'imap.fastmail.com', smtp: 'smtp.fastmail.com', note: 'Fastmail needs an app password (Settings → Privacy & Security → App passwords).' },
  'gmx.net': { imap: 'imap.gmx.net', smtp: 'mail.gmx.net' },
  'gmx.ch': { imap: 'imap.gmx.net', smtp: 'mail.gmx.net' },
  'gmx.de': { imap: 'imap.gmx.net', smtp: 'mail.gmx.net' },
  'web.de': { imap: 'imap.web.de', smtp: 'smtp.web.de', smtpPort: 587, smtpSecurity: 'starttls' },
  'posteo.de': { imap: 'posteo.de', smtp: 'posteo.de' },
  'mailbox.org': { imap: 'imap.mailbox.org', smtp: 'smtp.mailbox.org' },
  'zoho.com': { imap: 'imap.zoho.com', smtp: 'smtp.zoho.com' },
  'outlook.com': { imap: 'outlook.office365.com', smtp: 'smtp-mail.outlook.com', smtpPort: 587, smtpSecurity: 'starttls', note: 'Outlook.com and Microsoft 365 mostly accept only modern sign-in (OAuth), which isn\'t supported here yet: a password works only where your administrator still allows it.' },
  'hotmail.com': { imap: 'outlook.office365.com', smtp: 'smtp-mail.outlook.com', smtpPort: 587, smtpSecurity: 'starttls', note: 'Outlook.com and Microsoft 365 mostly accept only modern sign-in (OAuth), which isn\'t supported here yet: a password works only where your administrator still allows it.' },
}

/** `/connectors`: what the person connected for themselves. */
export function ConnectorsPage() {
  const list = useQuery({ queryKey: ['my-connectors'], queryFn: () => api.get<Listing>('/me/connectors'), refetchInterval: 15_000 })
  const [editing, setEditing] = useState<Connector | Kind | null>(null)
  const [secret, setSecret] = useState<{ name: string; url: string; token: string } | null>(null)
  const allowed = list.data?.allowed ?? true
  const got = list.data?.connectors ?? []
  const mailboxes = got.filter((c) => c.kind === 'mail')
  // each mailbox with its listeners below it, then the rest
  const below = (m: Connector) => got.filter((c) => c.kind === 'mail_listener' && c.config.mailboxId === m.id)
  const grouped = mailboxes.flatMap((m) => [m, ...below(m)])
  const items = [...grouped, ...got.filter((c) => !grouped.includes(c))]
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="page-head">
          <div className="grow">
            <h1>Connectors</h1>
            <div className="muted">What you connect for yourself: your mail for the models in your chats, and listeners that hand what arrives to a chat.</div>
          </div>
          {allowed && (
            <div className="row">
              <button className="btn" onClick={() => setEditing('http')}>
                <Plus size={16} /> HTTP listener
              </button>
              {mailboxes.length > 0 && (
                <button className="btn" onClick={() => setEditing('mail_listener')}>
                  <Plus size={16} /> Mail listener
                </button>
              )}
              <button className="btn primary" onClick={() => setEditing('mail')}>
                <Plus size={16} /> Mailbox
              </button>
            </div>
          )}
        </div>
        <ErrorText error={list.error} />
        {!allowed && <div className="card muted" style={{ marginBottom: 12 }}>Your organization has switched personal connectors off. Those you have stay here, unused; you can still remove them.</div>}
        {list.data && items.length === 0 && allowed && (
          <div className="card muted">
            <p style={{ marginTop: 0 }}>
              <b>A mailbox</b> gives the models in your chats your mail (IMAP and SMTP): they find, read and summarize it, and write, file or delete it as far as you allow, asking you first.
            </p>
            <p>
              <b>A mail listener</b> hands the new messages of a mailbox to a chat, where a model does with them what you ask. A mailbox can have as many as you like, each for other senders or subjects, with its own
              instructions and chat.
            </p>
            <p style={{ marginBottom: 0 }}>
              <b>An HTTP listener</b> is an address of your own; have as many as you like, each with its own instructions and chat. What another system sends there (a webhook: a build that failed, a form, an alert) is handed to a chat in the same way.
            </p>
          </div>
        )}
        <div className="connector-list">
          {items.map((c) => (
            <ConnectorCard key={c.id} c={c} all={items} onEdit={() => setEditing(c)} />
          ))}
        </div>
      </div>
      {editing && (
        <ConnectorDialog
          c={typeof editing === 'string' ? null : editing}
          kind={typeof editing === 'string' ? editing : editing.kind}
          mailboxes={mailboxes}
          onClose={() => setEditing(null)}
          onToken={(name, url, token) => setSecret({ name, url, token })}
        />
      )}
      {secret && <TokenDialog {...secret} onClose={() => setSecret(null)} />}
    </div>
  )
}

function ConnectorCard({ c, all, onEdit }: { c: Connector; all: Connector[]; onEdit: () => void }) {
  const qc = useQueryClient()
  const done = () => qc.invalidateQueries({ queryKey: ['my-connectors'] })
  const toggle = useMutation({ mutationFn: () => api.patch(`/me/connectors/${c.id}`, { enabled: !c.enabled }), onSuccess: done })
  const check = useMutation({ mutationFn: () => api.post<{ ok: boolean; detail: string }>(`/me/connectors/${c.id}/check`), onSettled: done })
  const listens = c.kind !== 'mail'
  const box = all.find((x) => x.id === c.config.mailboxId)
  const listeners = all.filter((x) => x.kind === 'mail_listener' && x.config.mailboxId === c.id).length
  const may = c.config.allow ?? []
  return (
    <div className={`card connector-card${c.enabled ? '' : ' off'}`}>
      <div className="row" style={{ flexWrap: 'nowrap', alignItems: 'flex-start' }}>
        <div className="connector-icon">{c.kind === 'mail' ? <Mail size={18} /> : c.kind === 'mail_listener' ? <Inbox size={18} /> : <Webhook size={18} />}</div>
        <div className="grow" style={{ minWidth: 0 }}>
          <div className="row" style={{ gap: 8 }}>
            <strong>{c.name}</strong>
            {!c.enabled && <span className="badge">off</span>}
            {c.enabled && c.listening?.state === 'watching' && <span className="badge accent">listening</span>}
            {c.enabled && c.listening && c.listening.state !== 'watching' && <span className="badge warn" title={c.listening.error ?? ''}>{c.listening.state}</span>}
            {c.waiting > 0 && <span className="badge warn" title="Arrived, and not in the chat yet">{c.waiting} waiting</span>}
          </div>
          {c.kind === 'mail' ? (
            <div className="muted" style={{ fontSize: 13.5 }}>
              {c.config.address} · models may read{may.length ? `, ${may.join(', ')}` : ' only'}
              {may.length > 0 && (c.config.ask === false ? ' without asking' : ' after asking you')}
              {c.account && <> · named <code>{c.account}</code> in chats</>}
              {listeners > 0 && <> · {plural(listeners, 'listener')}</>}
            </div>
          ) : c.kind === 'mail_listener' ? (
            <div className="muted" style={{ fontSize: 13.5 }}>
              New mail in <b>{box?.name ?? 'a mailbox that is gone'}</b>
              {c.config.from && <> from {c.config.from}</>}
              {c.config.subject && <> with “{c.config.subject}” in the subject</>}
              {!c.config.from && !c.config.subject && ': all of it'}
              {box && !box.enabled && ' (the mailbox is switched off)'}
              {(c.config.rules?.length ?? 0) > 0 && <> · {plural(c.config.rules!.length, 'rule')}</>}
              {c.config.others === 'ignore' && ', other mail ignored'}
              {box && (c.config.rules ?? []).some((r) => r.access === 'instruct' || r.access === 'act') && !(box.config.allow ?? []).includes('send') && (
                <div className="faint">Its mailbox doesn't allow sending: senders who may give instructions can't be answered by mail.</div>
              )}
            </div>
          ) : (
            <div className="row" style={{ gap: 4, flexWrap: 'nowrap' }}>
              <code className="connector-url">POST {c.url}</code>
              {c.url && <CopyButton text={c.url} label="Copy the address" />}
            </div>
          )}
          {listens && (
            <div className="faint" style={{ fontSize: 12.5, marginTop: 4 }}>
              {c.events > 0 ? <>{plural(c.events, c.kind === 'http' ? 'request' : 'message')} so far, the last {c.lastEventAt ? ago(c.lastEventAt) : ''}</> : c.kind === 'http' ? 'Nothing arrived yet' : 'No mail for it since it listens'}
              {c.chatId && <> · <Link to={`/c/${c.chatId}`}>{c.projectChats.length ? 'its chat outside projects' : 'its chat'}</Link></>}
              {c.projectChats.map((x) => (
                <span key={x.chatId}> · <Link to={`/c/${x.chatId}`}>in {x.project}</Link></span>
              ))}
            </div>
          )}
          {c.lastError && <div className="error-text" style={{ fontSize: 13, marginTop: 4 }}>{c.lastError}</div>}
          {check.data && <div className={check.data.ok ? "muted" : "error-text"} style={{ fontSize: 13, marginTop: 4, whiteSpace: 'pre-wrap' }}>{check.data.detail}</div>}
          <ErrorText error={toggle.error ?? check.error} />
        </div>
        <div className="row" style={{ gap: 6, flexWrap: 'nowrap' }}>
          {c.kind === 'mail' && c.enabled && (
            <button className="btn" disabled={check.isPending} onClick={() => check.mutate()} title="Sign in to the mail servers now">
              {check.isPending ? 'Checking…' : 'Check'}
            </button>
          )}
          <button className="btn" disabled={toggle.isPending} onClick={() => toggle.mutate()}>{c.enabled ? 'Switch off' : 'Switch on'}</button>
          <button className="btn" onClick={onEdit}>Edit</button>
        </div>
      </div>
    </div>
  )
}

const endpoint = (e: Partial<Endpoint> | undefined, security: Security): Endpoint => ({ host: e?.host ?? '', port: e?.port ?? null, security: e?.security ?? security })

function ConnectorDialog({ c, kind, mailboxes, onClose, onToken }: { c: Connector | null; kind: Kind; mailboxes: Connector[]; onClose: () => void; onToken: (name: string, url: string, token: string) => void }) {
  const qc = useQueryClient()
  const models = useQuery({ queryKey: ['models'], queryFn: () => api.get<ModelInfo[]>('/models') })
  const cfg = c?.config ?? {}
  const [f, setF] = useState({
    name: c?.name ?? '',
    prompt: c?.prompt ?? '',
    secret: '',
    address: cfg.address ?? '',
    displayName: cfg.displayName ?? '',
    username: cfg.username ?? '',
    imap: endpoint(cfg.imap, 'tls'),
    smtp: endpoint(cfg.smtp, 'tls'),
    allow: cfg.allow ?? [],
    ask: cfg.ask ?? true,
    mailboxId: cfg.mailboxId ?? mailboxes[0]?.id ?? '',
    from: cfg.from ?? '',
    subject: cfg.subject ?? '',
    modelId: cfg.modelId ?? '',
    projectId: cfg.projectId ?? '',
    rules: (cfg.rules ?? []).map((r): Rule => ({ ...r, from: r.from ?? '', subject: r.subject ?? '', projectId: r.projectId ?? '' })),
    others: cfg.others ?? 'inform',
  })
  const projects = useQuery({ queryKey: ['projects'], queryFn: () => api.get<ProjectSummary[]>('/projects'), staleTime: 30_000, enabled: kind !== 'mail' })
  const [servers, setServers] = useState(!!c)
  const [confirming, setConfirming] = useState(false)
  const domain = f.address.split('@')[1]?.toLowerCase().trim() ?? ''
  const known = PROVIDERS[domain]
  // the servers follow the address until the person touched them
  const address = (value: string) => {
    const d = value.split('@')[1]?.toLowerCase().trim() ?? ''
    const p = PROVIDERS[d]
    if (c || servers) return setF({ ...f, address: value })
    setF({
      ...f,
      address: value,
      imap: { host: p?.imap ?? (d ? `imap.${d}` : ''), port: null, security: 'tls' },
      smtp: { host: p?.smtp ?? (d ? `smtp.${d}` : ''), port: p?.smtpPort ?? null, security: p?.smtpSecurity ?? 'tls' },
    })
  }
  const done = () => {
    qc.invalidateQueries({ queryKey: ['my-connectors'] })
    onClose()
  }
  const save = useMutation({
    mutationFn: () => {
      const config =
        kind === 'mail'
          ? { address: f.address, displayName: f.displayName, username: f.username, imap: f.imap, smtp: f.smtp, allow: f.allow, ask: f.ask }
          : kind === 'mail_listener'
            ? { mailboxId: f.mailboxId, from: f.from, subject: f.subject, modelId: f.modelId, projectId: f.projectId, rules: f.rules, others: f.others }
            : { modelId: f.modelId, projectId: f.projectId }
      const body = { kind, name: f.name || (kind === 'mail' ? f.address : ''), prompt: f.prompt, config, secret: f.secret || undefined }
      return c ? api.patch<void>(`/me/connectors/${c.id}`, body).then(() => null) : api.post<{ id: string; token: string | null; url: string | null }>('/me/connectors', body)
    },
    onSuccess: (r) => {
      if (r?.token && r.url) onToken(f.name, r.url, r.token)
      done()
    },
  })
  const remove = useMutation({ mutationFn: () => api.del(`/me/connectors/${c!.id}`), onSuccess: done })
  const renew = useMutation({
    mutationFn: () => api.post<{ token: string; url: string }>(`/me/connectors/${c!.id}/token`),
    onSuccess: (r) => {
      onToken(c!.name, r.url, r.token)
      done()
    },
  })
  const rule = (i: number, r: Partial<Rule>) => setF({ ...f, rules: f.rules.map((x, j) => (j === i ? { ...x, ...r } : x)) })
  const move = (i: number, by: number) => {
    const rules = [...f.rules]
    const [r] = rules.splice(i, 1)
    rules.splice(i + by, 0, r)
    setF({ ...f, rules })
  }
  const projectOptions = (none: string) => (
    <>
      <option value="">{none}</option>
      {projects.data?.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
    </>
  )
  const box = mailboxes.find((m) => m.id === f.mailboxId)
  const allow = (p: 'send' | 'modify' | 'delete', on: boolean) => setF({ ...f, allow: on ? [...f.allow, p] : f.allow.filter((x) => x !== p) })
  const server = (key: 'imap' | 'smtp', label: string, ports: string) => (
    <div className="connector-server">
      <label className="field" style={{ flex: 3 }}>
        <span>{label}</span>
        <input className="input" value={f[key].host} onChange={(e) => setF({ ...f, [key]: { ...f[key], host: e.target.value.trim() } })} placeholder={`${key}.example.com`} />
      </label>
      <label className="field" style={{ flex: 1 }}>
        <span>Port</span>
        <input className="input" inputMode="numeric" value={f[key].port ?? ''} onChange={(e) => setF({ ...f, [key]: { ...f[key], port: Number(e.target.value) || null } })} placeholder={ports} />
      </label>
      <label className="field" style={{ flex: 2 }}>
        <span>Encryption</span>
        <select className="input" value={f[key].security} onChange={(e) => setF({ ...f, [key]: { ...f[key], security: e.target.value as Security } })}>
          <option value="tls">TLS</option>
          <option value="starttls">STARTTLS</option>
          {f[key].security === 'plain' && <option value="plain">none</option>}
        </select>
      </label>
    </div>
  )
  const listens = kind !== 'mail'
  return (
    <Dialog title={c ? `Edit ${c.name}` : kind === 'mail' ? 'Connect a mailbox' : kind === 'mail_listener' ? 'Add a mail listener' : 'Add an HTTP listener'} onClose={onClose} wide>
      {kind === 'mail' ? (
        <>
          <div className="two-col">
            <label className="field">
              <span>E-mail address</span>
              <input className="input" type="email" autoFocus={!c} value={f.address} onChange={(e) => address(e.target.value)} placeholder="you@example.com" />
            </label>
            <label className="field">
              <span>Password{c?.hasSecret ? ' (leave empty to keep it)' : ''}</span>
              <input className="input" type="password" autoComplete="new-password" value={f.secret} onChange={(e) => setF({ ...f, secret: e.target.value })} />
            </label>
          </div>
          {known?.note && <div className="hint" style={{ marginTop: -6, marginBottom: 12 }}>{known.note}</div>}
          <div className="two-col">
            <label className="field">
              <span>Name</span>
              <input className="input" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} placeholder={f.address || 'Work mail'} maxLength={60} />
            </label>
            <label className="field">
              <span>Your name in mail you send (optional)</span>
              <input className="input" value={f.displayName} onChange={(e) => setF({ ...f, displayName: e.target.value })} />
            </label>
          </div>
          {servers ? (
            <>
              {server('imap', 'Incoming server (IMAP)', '993')}
              {server('smtp', 'Outgoing server (SMTP)', f.smtp.security === 'starttls' ? '587' : '465')}
              <label className="field">
                <span>User name, if it isn't the address</span>
                <input className="input" value={f.username} onChange={(e) => setF({ ...f, username: e.target.value })} autoComplete="off" />
              </label>
            </>
          ) : (
            <div className="hint" style={{ marginBottom: 12 }}>
              {f.imap.host ? <>Servers: <code>{f.imap.host}</code> and <code>{f.smtp.host}</code>. </> : null}
              <button className="link-btn" onClick={() => setServers(true)}>Set the servers yourself</button>
            </div>
          )}
          <h3 style={{ margin: '4px 0 8px' }}>What models may do</h3>
          <div className="hint" style={{ marginBottom: 8 }}>In your chats, models can always find and read the mail of this mailbox. Beyond that:</div>
          <label className="check">
            <input type="checkbox" checked={f.allow.includes('send')} onChange={(e) => allow('send', e.target.checked)} />
            <span>Write: send, answer and forward mail, save drafts</span>
          </label>
          <label className="check">
            <input type="checkbox" checked={f.allow.includes('modify')} onChange={(e) => allow('modify', e.target.checked)} />
            <span>File: mark as read, flag, move, archive</span>
          </label>
          <label className="check">
            <input type="checkbox" checked={f.allow.includes('delete')} onChange={(e) => allow('delete', e.target.checked)} />
            <span>Delete mail and folders</span>
          </label>
          {f.allow.length > 0 && (
            <label className="check">
              <input type="checkbox" checked={f.ask} onChange={(e) => setF({ ...f, ask: e.target.checked })} />
              <span>Ask me in the chat before any of that happens <span className="faint">(recommended: what a mail says can mislead a model)</span></span>
            </label>
          )}
          <div className="hint">To have new mail handed to a chat, add a mail listener for this mailbox afterwards: as many as you like.</div>
        </>
      ) : kind === 'mail_listener' ? (
        <>
          <div className="two-col">
            <label className="field">
              <span>Name</span>
              <input className="input" autoFocus={!c} value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} placeholder="Invoices" maxLength={60} />
            </label>
            <label className="field">
              <span>Mailbox</span>
              <select className="input" value={f.mailboxId} onChange={(e) => setF({ ...f, mailboxId: e.target.value })}>
                {mailboxes.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
              </select>
            </label>
          </div>
          <div className="two-col">
            <label className="field">
              <span>Only from (optional)</span>
              <input className="input" value={f.from} onChange={(e) => setF({ ...f, from: e.target.value })} placeholder="boss@example.com, @customer.com" />
            </label>
            <label className="field">
              <span>Only with a subject containing (optional)</span>
              <input className="input" value={f.subject} onChange={(e) => setF({ ...f, subject: e.target.value })} placeholder="invoice, urgent" />
            </label>
          </div>
          <div className="hint" style={{ marginTop: -6, marginBottom: 12 }}>Every new message in the inbox that fits is handed to this listener's chat. A message that fits several listeners goes to each of them.</div>
          <h3 style={{ margin: '4px 0 4px' }}>Senders and projects</h3>
          <div className="hint" style={{ marginBottom: 8 }}>
            Rules decide by sender and subject which project a message is handled in (a chat of this listener in that project, with its instructions and files) and how far its sender may instruct the
            model. The first rule that fits counts: put a sender's special cases (by subject) above their general rule. Senders are addresses (<code>anna@example.com</code>) or domains
            (<code>@example.com</code>, with its subdomains). Who may give instructions must have their address confirmed by your mail provider (DMARC or DKIM); otherwise their mail is information only.
          </div>
          <div className="connector-rules">
            {f.rules.map((r, i) => (
              <div className="connector-rule" key={i}>
                <input className="input" value={r.from ?? ''} onChange={(e) => rule(i, { from: e.target.value })} placeholder="Senders: anna@example.com, @acme.com" aria-label="Senders" />
                <input className="input" value={r.subject ?? ''} onChange={(e) => rule(i, { subject: e.target.value })} placeholder="Subject words" aria-label="Subject words" />
                <select className="input" value={r.projectId ?? ''} onChange={(e) => rule(i, { projectId: e.target.value })} aria-label="Project" disabled={r.access === 'ignore'}>
                  {projectOptions("Listener's project")}
                </select>
                <select className="input" value={r.access} onChange={(e) => rule(i, { access: e.target.value as Access })} aria-label="What the sender may do" title={ACCESS.find((a) => a.value === r.access)?.hint}>
                  {ACCESS.map((a) => <option key={a.value} value={a.value}>{a.label}</option>)}
                </select>
                <div className="connector-rule-tools">
                  <button className="icon-btn" disabled={i === 0} onClick={() => move(i, -1)} title="Move up"><ArrowUp size={15} /></button>
                  <button className="icon-btn" disabled={i === f.rules.length - 1} onClick={() => move(i, 1)} title="Move down"><ArrowDown size={15} /></button>
                  <button className="icon-btn" onClick={() => setF({ ...f, rules: f.rules.filter((_, j) => j !== i) })} title="Remove the rule"><X size={15} /></button>
                </div>
              </div>
            ))}
            <div>
              <button className="btn" onClick={() => setF({ ...f, rules: [...f.rules, { from: '', subject: '', projectId: '', access: 'inform' }] })}>
                <Plus size={15} /> Rule
              </button>
            </div>
          </div>
          {f.rules.some((r) => r.access === 'instruct' || r.access === 'act') && (
            <div className="hint" style={{ marginBottom: 10 }}>
              {ACCESS.filter((a) => a.value === 'instruct' || a.value === 'act').map((a) => <div key={a.value}><b>{a.value === 'act' ? 'Act (write access)' : 'Instructions'}:</b> {a.hint}</div>)}
              {box && !(box.config.allow ?? []).includes('send') && <div className="error-text">{box.name} doesn't allow sending: allow it in the mailbox so the model can answer them.</div>}
            </div>
          )}
          <div className="two-col">
            <label className="field">
              <span>Project of its chat</span>
              <select className="input" value={f.projectId} onChange={(e) => setF({ ...f, projectId: e.target.value })}>
                {projectOptions('No project')}
              </select>
            </label>
            <label className="field">
              <span>Mail no rule fits</span>
              <select className="input" value={f.others} onChange={(e) => setF({ ...f, others: e.target.value as 'inform' | 'ignore' })}>
                <option value="inform">Information for me, in the listener's project</option>
                <option value="ignore">Ignore</option>
              </select>
            </label>
          </div>
        </>
      ) : (
        <>
          <label className="field">
            <span>Name</span>
            <input className="input" autoFocus={!c} value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} placeholder="Build failures" maxLength={60} />
          </label>
          <label className="field">
            <span>Project of its chat</span>
            <select className="input" value={f.projectId} onChange={(e) => setF({ ...f, projectId: e.target.value })}>
              {projectOptions('No project')}
            </select>
          </label>
          <div className="hint" style={{ marginTop: -6, marginBottom: 12 }}>
            {c ? (
              <>Requests go to <code>{c.url}</code> with the token ({c.tokenHint}). </>
            ) : (
              'You get an address and a token. What is sent there with POST (JSON, a form, text; up to 256 kB) is handed to a chat of yours, where a model answers the instructions below.'
            )}
          </div>
        </>
      )}
      {listens && (
        <>
          <label className="field">
            <span>Instructions: what the model does with what arrives</span>
            <textarea
              className="input"
              rows={4}
              value={f.prompt}
              onChange={(e) => setF({ ...f, prompt: e.target.value })}
              placeholder={kind === 'http' ? 'Say briefly what it is about and what, if anything, I should do.' : 'Summarize each message in a few lines and say whether it needs an answer or an action from me.'}
            />
          </label>
          <label className="field">
            <span>Model of its chat</span>
            <select className="input" value={f.modelId} onChange={(e) => setF({ ...f, modelId: e.target.value })}>
              <option value="">Your organization's default model</option>
              {models.data?.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
            </select>
            <div className="hint">
              {kind === 'mail_listener' ? 'Everything goes to a chat per project' : 'Everything goes to one chat'}, which appears in your chat list{c?.chatId ? <> (<Link to={`/c/${c.chatId}`} onClick={onClose}>open it</Link>)</> : ' with the first event'}. There you can change its model and what it may use, like in any chat.
              {c?.chatId && ' The model chosen here counts when a new chat is made (after you deleted the old one).'}
            </div>
          </label>
        </>
      )}
      <ErrorText error={save.error ?? remove.error ?? renew.error} />
      <div className="actions">
        {c && !confirming && <button className="btn danger" onClick={() => setConfirming(true)}>Remove</button>}
        {c && confirming && <button className="btn danger" disabled={remove.isPending} onClick={() => remove.mutate()}>Really remove it</button>}
        {c && kind === 'http' && <button className="btn" disabled={renew.isPending} onClick={() => renew.mutate()} title="The old token stops working">New token</button>}
        <span className="grow" />
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={save.isPending || (kind === 'mail' ? !f.address || (!c && !f.secret) : !f.name.trim() || (kind === 'mail_listener' && !f.mailboxId))} onClick={() => save.mutate()}>
          {c ? 'Save' : kind === 'mail' ? 'Connect' : 'Add'}
        </button>
      </div>
    </Dialog>
  )
}

function TokenDialog({ name, url, token, onClose }: { name: string; url: string; token: string; onClose: () => void }) {
  const curl = `curl -X POST '${url}' \\\n  -H 'Authorization: Bearer ${token}' \\\n  -H 'Content-Type: application/json' \\\n  -d '{"hello": "world"}'`
  return (
    <Dialog title={`The address of ${name}`} onClose={onClose} wide>
      <p className="muted" style={{ marginTop: 0 }}>The token is shown this once: keep it where the sender is set up. Whoever has it can put messages into your chat.</p>
      <label className="field">
        <span>Address</span>
        <div className="row" style={{ flexWrap: 'nowrap' }}><code className="connector-url grow">{url}</code><CopyButton text={url} /></div>
      </label>
      <label className="field">
        <span>Token</span>
        <div className="row" style={{ flexWrap: 'nowrap' }}><code className="connector-url grow">{token}</code><CopyButton text={token} /></div>
      </label>
      <div className="hint" style={{ marginBottom: 6 }}>
        Send it as <code>Authorization: Bearer …</code>, or, where the sender can't set headers, add <code>?token=…</code> to the address. An <code>Idempotency-Key</code> header makes a repeated request arrive once.
      </div>
      <div className="row" style={{ flexWrap: 'nowrap', alignItems: 'flex-start' }}>
        <pre className="connector-curl grow">{curl}</pre>
        <CopyButton text={curl} label="Copy the command" />
      </div>
      <div className="actions">
        <span className="grow" />
        <button className="btn primary" onClick={onClose}>Done</button>
      </div>
    </Dialog>
  )
}
