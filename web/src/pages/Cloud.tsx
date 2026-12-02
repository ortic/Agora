import { useState } from 'react'
import { Link } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Database, FolderOpen, Globe, Pencil, Play, Plus, Server, Square, Terminal, Trash2, Users, X } from 'lucide-react'
import { ago, api, plural, type CloudEnv, type CloudInfo, type CloudPort } from '../api'
import { CopyButton, Dialog, ErrorText } from '../ui'

export const gib = (bytes: number) => (bytes >= 1e9 ? `${(bytes / 1024 ** 3).toFixed(1)} GiB` : `${Math.max(0, Math.round(bytes / 1024 ** 2))} MiB`)

const STATUS: Record<CloudEnv['status'], [string, string]> = {
  running: ['running', 'accent'],
  starting: ['starting', 'warn'],
  stopping: ['stopping', 'warn'],
  stopped: ['stopped', ''],
  failed: ["didn't start", 'danger'],
}

export function StatusBadge({ env }: { env: CloudEnv }) {
  const [label, cls] = STATUS[env.status]
  return <span className={`badge ${cls}`}>{label}</span>
}

/** `/cloud`: the person's cloud environments and those others share with them. */
export function CloudPage() {
  const qc = useQueryClient()
  const info = useQuery({
    queryKey: ['cloud'],
    queryFn: () => api.get<CloudInfo>('/cloud'),
    // while something starts or stops, look again soon
    refetchInterval: (q) => (q.state.data?.envs.some((e) => e.status === 'starting' || e.status === 'stopping') ? 2000 : 20_000),
  })
  const [name, setName] = useState<string | null>(null)
  const create = useMutation({
    mutationFn: () => api.post('/cloud/envs', { name: name ?? '' }),
    onSuccess: () => {
      setName(null)
      qc.invalidateQueries({ queryKey: ['cloud'] })
    },
  })
  const d = info.data
  const own = d?.envs.filter((e) => e.mine) ?? []
  const shared = d?.envs.filter((e) => !e.mine) ?? []
  const several = !!d && (d.maxEnvs > 1 || own.length > 1)
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="page-head">
          <div className="grow">
            <h1>Cloud environments</h1>
            <div className="muted">
              A virtual machine on the server where models work on code for you: it keeps running when your computer is off. Turn on <b>Server</b> in the message box to work in it.
            </div>
          </div>
          {d?.available && own.length > 0 && own.length < d.maxEnvs && name === null && (
            <button className="btn" onClick={() => setName('')}>
              <Plus size={15} /> New environment
            </button>
          )}
        </div>
        <ErrorText error={info.error} />
        {d && !d.available && (
          <div className="card muted">Your organization doesn't give you a cloud environment.{own.length ? ' What you had stays until you delete it.' : ''}</div>
        )}
        {d?.available && (
          <p className="faint" style={{ fontSize: 13, marginTop: 0 }}>
            {d.config.cpus} processors, {gib(d.config.memoryMib * 1024 ** 2)} of memory, a disk of {d.config.diskGib} GiB{d.config.network ? '' : ', no network'}.{' '}
            {d.config.idleStopMinutes > 0 && `One stops after ${plural(d.config.idleStopMinutes, 'minute')} without use${d.config.allowKeepRunning ? ' unless you keep it running' : ''}. `}
            {d.config.noticeAfterDays > 0 && `After ${plural(d.config.noticeAfterDays, 'day')} without use you are asked whether you still need it${d.config.deleteAfterDays > 0 ? `; without an answer it is deleted ${plural(d.config.deleteAfterDays, 'day')} later` : ''}. `}
            {several && `You have ${own.length} of the ${plural(d.maxEnvs, 'environment')} you may have${d.config.maxRunningPerPerson > 0 && d.config.maxRunningPerPerson < Math.max(d.maxEnvs, own.length) ? `; ${d.config.maxRunningPerPerson} of them can run at once` : ''}. `}
            {several && 'Chats work in your default one unless the chat or its project names another.'}
          </p>
        )}
        {name !== null && (
          <form
            className="card row"
            style={{ gap: 8, alignItems: 'flex-end', marginBottom: 14 }}
            onSubmit={(e) => {
              e.preventDefault()
              create.mutate()
            }}
          >
            <label className="field grow" style={{ margin: 0 }}>
              <span>Name of the new environment</span>
              <input className="input" autoFocus value={name} maxLength={60} placeholder={`Environment ${own.length + 1}`} onChange={(e) => setName(e.target.value)} />
            </label>
            <button className="btn primary" disabled={create.isPending}><Server size={15} /> Create and start it</button>
            <button type="button" className="btn ghost" onClick={() => setName(null)}>Cancel</button>
          </form>
        )}
        {own.map((e) => (
          <EnvCard key={e.id} env={e} info={d!} several={own.length > 1} />
        ))}
        {own.length === 0 && d?.available && (
          <div className="card">
            {d.maxEnvs > 0 ? (
              <>
                <p style={{ marginTop: 0 }}>You don't have an environment yet. It is made the first time a chat works on the server, or now:</p>
                <button className="btn primary" disabled={create.isPending} onClick={() => create.mutate()}>
                  <Server size={15} /> Create and start it
                </button>
              </>
            ) : (
              <span className="muted">You can't have environments of your own; you work in those others share with you.</span>
            )}
          </div>
        )}
        <ErrorText error={create.error} />
        {shared.length > 0 && (
          <>
            <h2 style={{ marginTop: 28 }}>Shared with you</h2>
            <p className="muted" style={{ marginTop: 0 }}>
              Environments of others: everyone one is shared with works in the same machine, and sees the same files. Choose one for a chat in its Cloud menu, or for a project on the project's page.
            </p>
            {shared.map((e) => (
              <EnvCard key={e.id} env={e} info={d!} several />
            ))}
          </>
        )}
      </div>
    </div>
  )
}

/** An environment's name, which its owner can change. */
function EnvName({ env }: { env: CloudEnv }) {
  const qc = useQueryClient()
  const [name, setName] = useState<string | null>(null)
  const save = useMutation({
    mutationFn: () => api.patch(`/cloud/envs/${env.id}`, { name }),
    onSuccess: () => {
      setName(null)
      qc.invalidateQueries({ queryKey: ['cloud'] })
    },
  })
  if (name === null) {
    return (
      <b className="grow">
        {env.name || 'Environment'}
        {!env.mine && <span className="faint" style={{ fontWeight: 400 }}> of {env.owner}</span>}
        {env.manage && (
          <button className="icon-btn" style={{ marginLeft: 4, verticalAlign: -3 }} title="Rename" aria-label={`Rename ${env.name}`} onClick={() => setName(env.name)}>
            <Pencil size={13} />
          </button>
        )}
      </b>
    )
  }
  return (
    <form
      className="row grow"
      style={{ gap: 6, alignItems: 'center' }}
      onSubmit={(e) => {
        e.preventDefault()
        if (name.trim()) save.mutate()
      }}
    >
      <input className="input grow" style={{ height: 30 }} autoFocus aria-label="Name" value={name} maxLength={60} onChange={(e) => setName(e.target.value)} />
      <button className="btn small" disabled={save.isPending || !name.trim()}>Save</button>
      <button type="button" className="btn small ghost" onClick={() => setName(null)}>Cancel</button>
      <ErrorText error={save.error} />
    </form>
  )
}

/** Who else works in an environment: its owner shares it with everyone or with groups. */
function Sharing({ env, info }: { env: CloudEnv; info: CloudInfo }) {
  const qc = useQueryClient()
  const share = useMutation({
    mutationFn: (b: { access?: CloudEnv['access']; groupIds?: string[] }) => api.patch(`/cloud/envs/${env.id}`, b),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['cloud'] }),
  })
  const ids = env.groupIds ?? []
  return (
    <div style={{ marginTop: 12 }}>
      <div className="muted" style={{ fontSize: 13, marginBottom: 4 }}>
        <Users size={12} /> Sharing <span className="faint">(people you share it with work in the same machine, with its files and its SSH key; only you manage it)</span>
      </div>
      <div className="row" style={{ gap: 16, flexWrap: 'wrap' }}>
        {(['private', 'everyone', 'groups'] as const).map((a) => (
          <label key={a} className="check" style={{ marginBottom: 0 }}>
            <input
              type="radio"
              name={`access-${env.id}`}
              checked={env.access === a}
              disabled={share.isPending || (a !== 'private' && !info.config.sharing) || (a === 'groups' && !info.groups.length)}
              onChange={() => share.mutate({ access: a })}
            />
            <span>
              {a === 'private' ? 'Only me' : a === 'everyone' ? 'Everyone in the organization' : 'Members of these groups'}
              {a === 'groups' && !info.groups.length && <span className="faint"> (you are in no group)</span>}
            </span>
          </label>
        ))}
      </div>
      {env.access === 'groups' && (
        <div className="row" style={{ gap: 14, flexWrap: 'wrap', margin: '6px 0 0 24px' }}>
          {info.groups.map((g) => {
            const on = ids.includes(g.id)
            return (
              <label key={g.id} className="check" style={{ marginBottom: 0 }}>
                <input type="checkbox" checked={on} disabled={share.isPending} onChange={() => share.mutate({ groupIds: on ? ids.filter((x) => x !== g.id) : [...ids, g.id] })} />
                {g.name}
              </label>
            )
          })}
        </div>
      )}
      {!info.config.sharing && <div className="faint" style={{ fontSize: 12.5, marginTop: 4 }}>Your organization has turned sharing off: nobody else works in it now.</div>}
      <ErrorText error={share.error} />
    </div>
  )
}

function EnvCard({ env, info, several }: { env: CloudEnv; info: CloudInfo; several: boolean }) {
  const qc = useQueryClient()
  const done = () => qc.invalidateQueries({ queryKey: ['cloud'] })
  const start = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/start`), onSuccess: done })
  const stop = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/stop`), onSuccess: done })
  const restart = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/restart`), onSuccess: done })
  const update = useMutation({ mutationFn: (b: { keepRunning?: boolean; keep?: boolean; default?: boolean }) => api.patch(`/cloud/envs/${env.id}`, b), onSuccess: done })
  const isDefault = env.id === info.defaultEnvId
  const [deleting, setDeleting] = useState(false)
  const [showConsole, setConsole] = useState(false)
  const busy = env.status === 'starting' || env.status === 'stopping'
  return (
    <div className="card" style={{ marginBottom: 14 }}>
      <div className="row" style={{ gap: 10, alignItems: 'center', flexWrap: 'wrap' }}>
        <Server size={18} />
        <EnvName env={env} />
        {env.mine && several && isDefault && <span className="badge" title="Your chats work in it unless the chat or its project names another">default</span>}
        {env.mine && env.access !== 'private' && info.config.sharing && <span className="badge accent">shared</span>}
        <StatusBadge env={env} />
        {env.status === 'running' || busy ? (
          <button className="btn" disabled={stop.isPending || env.status === 'stopping'} onClick={() => stop.mutate()} title="Shut it down; its disk stays">
            <Square size={14} /> Stop
          </button>
        ) : (
          info.available && (
            <button className="btn" disabled={start.isPending} onClick={() => start.mutate()}>
              <Play size={14} /> Start
            </button>
          )
        )}
      </div>
      {env.detail && <div className={env.status === 'failed' ? 'banner error' : 'muted'} style={{ marginTop: 10, fontSize: 13 }}>{env.detail}</div>}
      {env.restartToApply && (
        <div className="banner" style={{ marginTop: 10 }}>
          The settings now give it {env.settingsSize.cpus} processors, {gib(env.settingsSize.memoryMib * 1024 ** 2)} of memory and a disk of {env.settingsSize.diskGib} GiB.
          A restart applies them; what runs in it (dev servers, background jobs) ends.{' '}
          {env.manage ? (
            <button className="btn" style={{ marginLeft: 6 }} disabled={restart.isPending} onClick={() => restart.mutate()}>
              Restart now
            </button>
          ) : (
            'Its owner can restart it.'
          )}
        </div>
      )}
      {env.noticeAt && (
        <div className="banner" style={{ marginTop: 10 }}>
          It hasn't been used since {new Date(env.lastUsedAt).toLocaleDateString()}.{' '}
          {env.deleteAt ? <>It will be deleted with everything in it on <b>{new Date(env.deleteAt).toLocaleDateString()}</b> unless it is still needed.</> : 'Is it still needed?'}{' '}
          {env.manage && (
            <button className="btn" style={{ marginLeft: 6 }} disabled={update.isPending} onClick={() => update.mutate({ keep: true })}>
              Keep it
            </button>
          )}
        </div>
      )}
      <div className="faint" style={{ fontSize: 13, marginTop: 10 }}>
        {env.cpus} processors · {gib(env.memoryMib * 1024 ** 2)} memory · {gib(env.diskUsedBytes)} of {env.diskGib} GiB used · last used {ago(env.lastUsedAt)}
      </div>
      {env.manage && info.config.allowKeepRunning && (
        <label className="row" style={{ gap: 8, marginTop: 12, alignItems: 'center' }}>
          <input type="checkbox" checked={env.keepRunning} disabled={update.isPending} onChange={(e) => update.mutate({ keepRunning: e.target.checked })} />
          <span>
            Keep it running while nobody uses it <span className="faint">(for a dev server or a long job; it also comes back after a restart of the server)</span>
          </span>
        </label>
      )}
      {env.mine && (info.config.sharing || env.access !== 'private') && <Sharing env={env} info={info} />}
      {env.folders.length > 0 && (
        <div style={{ marginTop: 12 }}>
          <div className="muted" style={{ fontSize: 13, marginBottom: 4 }}>Folders and their web apps</div>
          {env.folders.map((f) => (
            <FolderRow key={f.path} env={env} folder={f} />
          ))}
          {env.folders.some((f) => f.port) && (
            <div className="faint" style={{ fontSize: 12.5, marginTop: 6 }}>
              What listens on the port in the environment (HTTPS on 443, a self-signed certificate is fine; plain HTTP on other ports) opens at the address
              {env.portsLocalOnly ? ' on the server itself: reach it with an SSH tunnel' : ', for everyone in your tailnet'}. For Docker: <code>-p 443:&lt;the container's port&gt;</code>.
            </div>
          )}
        </div>
      )}
      {(env.ports.length > 0 || (env.manage && env.portsAvailable)) && <Ports env={env} />}
      {!!env.jobs?.length && (
        <div style={{ marginTop: 12 }}>
          <div className="muted" style={{ fontSize: 13, marginBottom: 4 }}>Running in the background</div>
          {env.jobs.map((j) => (
            <div key={j.id} style={{ fontSize: 13 }}>
              <Terminal size={12} /> <code>{j.command}</code>
            </div>
          ))}
        </div>
      )}
      {env.publicKey && (
        <div style={{ marginTop: 12 }}>
          <div className="muted" style={{ fontSize: 13, marginBottom: 4 }}>
            Its SSH key: add it to a repository (as a deploy key) so the environment can clone and push.
          </div>
          <div className="row" style={{ gap: 8, alignItems: 'center' }}>
            <code style={{ fontSize: 12, overflowWrap: 'anywhere' }} className="grow">{env.publicKey}</code>
            <CopyButton text={env.publicKey} />
          </div>
        </div>
      )}
      <ErrorText error={start.error ?? stop.error ?? restart.error ?? update.error} />
      {env.manage && (
        <div className="row" style={{ gap: 8, marginTop: 14 }}>
          {env.status === 'running' && (
            <>
              <Link to={`/cloud/${env.id}/terminal`} className="btn">
                <Terminal size={14} /> Terminal
              </Link>
              <Link to={`/cloud/${env.id}/files`} className="btn">
                <FolderOpen size={14} /> Files
              </Link>
            </>
          )}
          <button className="btn" onClick={() => setConsole(true)}>Console output</button>
          {env.mine && several && !isDefault && (
            <button className="btn" disabled={update.isPending} onClick={() => update.mutate({ default: true })} title="Your chats work in it unless the chat or its project names another">
              Make it my default
            </button>
          )}
          <span className="grow" />
          <button className="btn danger" onClick={() => setDeleting(true)}>
            <Trash2 size={14} /> Delete
          </button>
        </div>
      )}
      {deleting && <DeleteDialog env={env} onClose={() => setDeleting(false)} />}
      {showConsole && <ConsoleDialog env={env} onClose={() => setConsole(false)} />}
    </div>
  )
}

function FolderRow({ env, folder: f }: { env: CloudEnv; folder: CloudEnv['folders'][number] }) {
  const qc = useQueryClient()
  const [editing, setEditing] = useState(false)
  const [guest, setGuest] = useState(String(f.guestPort))
  const save = useMutation({
    mutationFn: () => api.patch(`/cloud/envs/${env.id}/folders/${f.name}`, { guestPort: Number(guest) }),
    onSuccess: () => {
      setEditing(false)
      qc.invalidateQueries({ queryKey: ['cloud'] })
    },
  })
  return (
    <div style={{ fontSize: 13, padding: '3px 0' }}>
      <code>{f.path}</code> <span className="faint">{f.chats ? 'chats without a project' : f.project ?? '(project deleted)'}</span>
      {f.port && f.address && (
        <div className="row" style={{ gap: 6, alignItems: 'center', flexWrap: 'wrap', marginLeft: 12 }}>
          <Globe size={12} className="faint" />
          {env.portsLocalOnly ? <code>{f.address}</code> : <a href={f.address} target="_blank" rel="noreferrer">{f.address}</a>}
          <span className="faint">→ port</span>
          {editing ? (
            <>
              <input className="input" style={{ width: 80, height: 26 }} inputMode="numeric" value={guest} onChange={(e) => setGuest(e.target.value.replace(/\D/g, ''))} />
              <button className="btn small" disabled={save.isPending || !guest} onClick={() => save.mutate()}>Save</button>
              <button className="btn small ghost" onClick={() => setEditing(false)}>Cancel</button>
            </>
          ) : (
            <>
              <span className="faint">{f.guestPort} in the environment</span>
              {env.manage && (
                <button className="btn small ghost" onClick={() => setEditing(true)} title="Which port in the environment the address leads to">
                  Change
                </button>
              )}
            </>
          )}
          <ErrorText error={save.error} />
        </div>
      )}
    </div>
  )
}

/** Ports a person can open into the environment for a database or another app. */
const PRESETS: { label: string; name: string; port: number; kind: CloudPort['kind'] }[] = [
  { label: 'MariaDB / MySQL', name: 'MariaDB', port: 3306, kind: 'tcp' },
  { label: 'PostgreSQL', name: 'PostgreSQL', port: 5432, kind: 'tcp' },
  { label: 'Redis', name: 'Redis', port: 6379, kind: 'tcp' },
  { label: 'MongoDB', name: 'MongoDB', port: 27017, kind: 'tcp' },
  { label: 'Web app on 8080', name: 'Web app', port: 8080, kind: 'http' },
]

function Ports({ env }: { env: CloudEnv }) {
  const qc = useQueryClient()
  const done = () => qc.invalidateQueries({ queryKey: ['cloud'] })
  const [adding, setAdding] = useState(false)
  const [name, setName] = useState('')
  const [guest, setGuest] = useState('')
  const [kind, setKind] = useState<CloudPort['kind']>('tcp')
  const add = useMutation({
    mutationFn: () => api.post(`/cloud/envs/${env.id}/ports`, { name, guestPort: Number(guest), kind }),
    onSuccess: () => {
      setAdding(false)
      setName('')
      setGuest('')
      done()
    },
  })
  const remove = useMutation({ mutationFn: (id: string) => api.del(`/cloud/envs/${env.id}/ports/${id}`), onSuccess: done })
  const preset = (label: string) => {
    const p = PRESETS.find((x) => x.label === label)
    if (!p) return
    setName(p.name)
    setGuest(String(p.port))
    setKind(p.kind)
  }
  const hasTcp = env.ports.some((p) => p.kind === 'tcp')
  return (
    <div style={{ marginTop: 12 }}>
      <div className="muted" style={{ fontSize: 13, marginBottom: 4 }}>More ports</div>
      {env.ports.length === 0 && !adding && (
        <div className="faint" style={{ fontSize: 13 }}>None: add one to reach a database or another app in the environment from your computer.</div>
      )}
      {env.ports.map((p) => (
        <div key={p.id} className="row" style={{ gap: 6, alignItems: 'center', flexWrap: 'wrap', fontSize: 13, padding: '3px 0' }}>
          {p.kind === 'tcp' ? <Database size={12} className="faint" /> : <Globe size={12} className="faint" />}
          <b style={{ fontWeight: 600 }}>{p.name}</b>
          {p.kind === 'http' && !env.portsLocalOnly ? <a href={p.address} target="_blank" rel="noreferrer">{p.address}</a> : <code>{p.address}</code>}
          {p.kind === 'tcp' && <CopyButton text={p.address} />}
          <span className="faint">→ {p.guestPort} in the environment{p.kind === 'tcp' ? ' (TCP)' : ''}</span>
          {env.manage && (
            <button className="icon-btn" title={`Remove ${p.name}`} aria-label={`Remove ${p.name}`} disabled={remove.isPending} onClick={() => remove.mutate(p.id)}>
              <X size={14} />
            </button>
          )}
        </div>
      ))}
      {hasTcp && (
        <div className="faint" style={{ fontSize: 12.5, marginTop: 4 }}>
          Connect with the host and port, e.g. <code>mysql -h {env.ports.find((p) => p.kind === 'tcp')!.address.replace(/:(\d+)$/, ' -P $1')}</code>
          {env.portsLocalOnly ? ' on the server itself (an SSH tunnel from elsewhere)' : ' from any computer in your tailnet'}. The service has to listen on all addresses
          (MariaDB: <code>bind-address = 0.0.0.0</code>; PostgreSQL: <code>listen_addresses = '*'</code>), and its users have to be allowed from other hosts
          (<code>'app'@'%'</code>). There is no Agora sign-in in front: its own password is what protects it.
        </div>
      )}
      <ErrorText error={remove.error} />
      {env.manage && env.portsAvailable && (adding ? (
        <div className="row" style={{ gap: 6, alignItems: 'flex-end', flexWrap: 'wrap', marginTop: 6 }}>
          <label className="field" style={{ margin: 0 }}>
            <span>Common</span>
            <select className="input" style={{ height: 32 }} value="" onChange={(e) => preset(e.target.value)}>
              <option value="">Choose…</option>
              {PRESETS.map((p) => <option key={p.label}>{p.label}</option>)}
            </select>
          </label>
          <label className="field" style={{ margin: 0, flex: '1 1 140px' }}>
            <span>Name</span>
            <input className="input" style={{ height: 32 }} value={name} maxLength={40} onChange={(e) => setName(e.target.value)} placeholder="MariaDB" />
          </label>
          <label className="field" style={{ margin: 0, width: 110 }}>
            <span>Port in it</span>
            <input className="input" style={{ height: 32 }} inputMode="numeric" value={guest} onChange={(e) => setGuest(e.target.value.replace(/\D/g, ''))} placeholder="3306" />
          </label>
          <label className="field" style={{ margin: 0 }}>
            <span>Kind</span>
            <select className="input" style={{ height: 32 }} value={kind} onChange={(e) => setKind(e.target.value as CloudPort['kind'])}>
              <option value="tcp">TCP (database, cache)</option>
              <option value="http">Web app</option>
            </select>
          </label>
          <button className="btn primary" disabled={add.isPending || !name.trim() || !guest} onClick={() => add.mutate()}>Add</button>
          <button className="btn ghost" onClick={() => setAdding(false)}>Cancel</button>
        </div>
      ) : (
        <button className="btn small" style={{ marginTop: 6 }} onClick={() => setAdding(true)}>
          <Plus size={13} /> Add a port
        </button>
      ))}
      <ErrorText error={add.error} />
    </div>
  )
}

function DeleteDialog({ env, onClose }: { env: CloudEnv; onClose: () => void }) {
  const qc = useQueryClient()
  const del = useMutation({
    mutationFn: () => api.del(`/cloud/envs/${env.id}`),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['cloud'] })
      onClose()
    },
  })
  return (
    <Dialog title={`Delete “${env.name}”?`} onClose={onClose}>
      <p>
        The virtual machine and its disk are deleted with every file in it ({plural(env.folders.length, 'folder')}). What isn't pushed to a repository is lost.
        {env.access !== 'private' && ' The people it is shared with lose it too.'} Chats and projects that worked in it go on in your default environment (a new, empty one
        when you have none left).
      </p>
      <ErrorText error={del.error} />
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn danger" disabled={del.isPending} onClick={() => del.mutate()}>Delete</button>
      </div>
    </Dialog>
  )
}

export function ConsoleDialog({ env, onClose }: { env: CloudEnv; onClose: () => void }) {
  const out = useQuery({ queryKey: ['cloud-console', env.id], queryFn: () => api.get<{ text: string }>(`/cloud/envs/${env.id}/console`), refetchInterval: 3000 })
  return (
    <Dialog title="Console output" onClose={onClose} wide>
      <p className="muted" style={{ marginTop: 0 }}>What the virtual machine printed while it started (the end of it).</p>
      <ErrorText error={out.error} />
      <pre style={{ maxHeight: '60vh', overflow: 'auto', fontSize: 12, whiteSpace: 'pre-wrap' }}>{out.data?.text || '(nothing yet)'}</pre>
    </Dialog>
  )
}
