import { useState } from 'react'
import { Link } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Globe, Play, Server, Square, Terminal, Trash2 } from 'lucide-react'
import { ago, api, plural, type CloudEnv, type CloudInfo } from '../api'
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

/** `/cloud`: the person's cloud environment and those of the projects shared with them. */
export function CloudPage() {
  const qc = useQueryClient()
  const info = useQuery({
    queryKey: ['cloud'],
    queryFn: () => api.get<CloudInfo>('/cloud'),
    // while something starts or stops, look again soon
    refetchInterval: (q) => (q.state.data?.envs.some((e) => e.status === 'starting' || e.status === 'stopping') ? 2000 : 20_000),
  })
  const create = useMutation({ mutationFn: () => api.post('/cloud/envs'), onSuccess: () => qc.invalidateQueries({ queryKey: ['cloud'] }) })
  const d = info.data
  const own = d?.envs.find((e) => e.kind === 'own')
  const projects = d?.envs.filter((e) => e.kind === 'project') ?? []
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="page-head">
          <div className="grow">
            <h1>Cloud environment</h1>
            <div className="muted">
              A virtual machine on the server where models work on code for you: it keeps running when your computer is off. Turn on <b>Server</b> in the message box to work in it.
            </div>
          </div>
        </div>
        <ErrorText error={info.error} />
        {d && !d.available && (
          <div className="card muted">Your organization doesn't give you a cloud environment.{own ? ' The one you had stays until you delete it.' : ''}</div>
        )}
        {d?.available && (
          <p className="faint" style={{ fontSize: 13, marginTop: 0 }}>
            {d.config.cpus} processors, {gib(d.config.memoryMib * 1024 ** 2)} of memory, a disk of {d.config.diskGib} GiB{d.config.network ? '' : ', no network'}.{' '}
            {d.config.idleStopMinutes > 0 && `It stops after ${plural(d.config.idleStopMinutes, 'minute')} without use${d.config.allowKeepRunning ? ' unless you keep it running' : ''}. `}
            {d.config.noticeAfterDays > 0 && `After ${plural(d.config.noticeAfterDays, 'day')} without use you are asked whether you still need it${d.config.deleteAfterDays > 0 ? `; without an answer it is deleted ${plural(d.config.deleteAfterDays, 'day')} later` : ''}.`}
          </p>
        )}
        {own ? (
          <EnvCard env={own} info={d!} />
        ) : (
          d?.available && (
            <div className="card">
              <p style={{ marginTop: 0 }}>You don't have an environment yet. It is made the first time a chat works on the server, or now:</p>
              <button className="btn primary" disabled={create.isPending} onClick={() => create.mutate()}>
                <Server size={15} /> Create and start it
              </button>
              <ErrorText error={create.error} />
            </div>
          )
        )}
        {projects.length > 0 && (
          <>
            <h2 style={{ marginTop: 28 }}>Projects' environments</h2>
            <p className="muted" style={{ marginTop: 0 }}>Projects with an environment of their own: everyone a project is shared with works in it.</p>
            {projects.map((e) => (
              <EnvCard key={e.id} env={e} info={d!} />
            ))}
          </>
        )}
      </div>
    </div>
  )
}

function EnvCard({ env, info }: { env: CloudEnv; info: CloudInfo }) {
  const qc = useQueryClient()
  const done = () => qc.invalidateQueries({ queryKey: ['cloud'] })
  const start = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/start`), onSuccess: done })
  const stop = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/stop`), onSuccess: done })
  const restart = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/restart`), onSuccess: done })
  const update = useMutation({ mutationFn: (b: { keepRunning?: boolean; keep?: boolean }) => api.patch(`/cloud/envs/${env.id}`, b), onSuccess: done })
  const [deleting, setDeleting] = useState(false)
  const [showConsole, setConsole] = useState(false)
  const busy = env.status === 'starting' || env.status === 'stopping'
  return (
    <div className="card" style={{ marginBottom: 14 }}>
      <div className="row" style={{ gap: 10, alignItems: 'center', flexWrap: 'wrap' }}>
        <Server size={18} />
        <b className="grow">{env.kind === 'own' ? 'Your environment' : <Link to={`/projects/${env.projectId}`}>{env.projectName}</Link>}</b>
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
            "The project's owner can restart it."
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
            <Link to={`/cloud/${env.id}/terminal`} className="btn">
              <Terminal size={14} /> Terminal
            </Link>
          )}
          <button className="btn" onClick={() => setConsole(true)}>Console output</button>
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
    <Dialog title="Delete the environment?" onClose={onClose}>
      <p>
        The virtual machine and its disk are deleted with every file in it ({plural(env.folders.length, 'folder')}). What isn't pushed to a repository is lost. A new, empty
        environment is made when a chat works on the server again.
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
