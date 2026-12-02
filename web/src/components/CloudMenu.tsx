import { useEffect, useRef, useState } from 'react'
import { Link } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ChevronDown, Database, ExternalLink, FolderOpen, Globe, Play, Server, Settings2, Square, Terminal } from 'lucide-react'
import { api, chatEnv, type CloudEnv, type CloudInfo } from '../api'
import { CopyButton, ErrorText } from '../ui'

const STATUS: Record<CloudEnv['status'], string> = {
  running: 'running',
  starting: 'starting…',
  stopping: 'stopping…',
  stopped: 'stopped',
  failed: "didn't start",
}

/**
 * The chat's cloud environment in its header: whether it runs, and the way to its terminal,
 * its files (in the chat's folder), the chat's app and its other ports. The environment is
 * the first of `wanted` the person may work in (the chat's, their choice for the project, the
 * project's), otherwise their default; with several to choose from, the chat's is chosen here.
 */
export function CloudMenu({ projectId, wanted, onChoose }: { projectId: string | null; wanted: (string | null | undefined)[]; onChoose: (env: string) => void }) {
  const qc = useQueryClient()
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  const info = useQuery({
    queryKey: ['cloud'],
    queryFn: () => api.get<CloudInfo>('/cloud'),
    staleTime: 60_000,
    // while it is open, or something starts or stops, look again soon
    refetchInterval: (q) => (open || q.state.data?.envs.some((e) => e.status === 'starting' || e.status === 'stopping') ? 3000 : false),
  })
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
  const done = () => qc.invalidateQueries({ queryKey: ['cloud'] })
  const envs = info.data?.envs ?? []
  const env = chatEnv(info.data, wanted)
  const start = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env!.id}/start`), onSuccess: done })
  const stop = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env!.id}/stop`), onSuccess: done })
  const create = useMutation({ mutationFn: () => api.post('/cloud/envs'), onSuccess: done })
  if (!info.data || (!info.data.available && !env)) return null

  const folder = env?.folders.find((f) => (projectId ? f.projectId === projectId : f.chats))
  const running = env?.status === 'running'
  const busy = env?.status === 'starting' || env?.status === 'stopping'
  const dot = !env ? '' : running ? 'on' : busy ? 'busy' : env.status === 'failed' ? 'bad' : ''
  const close = () => setOpen(false)
  return (
    <div className="model-picker cloud-menu" ref={ref}>
      <button className="btn ghost" onClick={() => setOpen(!open)} aria-haspopup="menu" aria-expanded={open} title={env ? `Cloud environment: ${STATUS[env.status]}` : 'Cloud environment'}>
        <span className={`status-dot ${dot}`} />
        <Server size={15} />
        <span className="hide-narrow">{env && envs.length > 1 ? env.name : 'Cloud'}</span>
        <ChevronDown size={15} />
      </button>
      {open && (
        <div className="menu right cloud" role="menu">
          <div className="cloud-head">
            <div className="grow">
              <div style={{ fontWeight: 600 }}>{env ? env.name : 'Your environment'}{env && !env.mine && <span className="faint" style={{ fontWeight: 400 }}> of {env.owner}</span>}</div>
              <div className="sub">{env ? STATUS[env.status] : 'not made yet'}</div>
            </div>
            {!env ? (
              info.data.maxEnvs > 0 && <button className="btn small" disabled={create.isPending} onClick={() => create.mutate()}><Play size={13} /> Create</button>
            ) : running || busy ? (
              env.manage && <button className="btn small" disabled={stop.isPending || env.status === 'stopping'} onClick={() => stop.mutate()} title="Shut it down; its disk stays"><Square size={12} /> Stop</button>
            ) : (
              <button className="btn small" disabled={start.isPending} onClick={() => start.mutate()}><Play size={13} /> Start</button>
            )}
          </div>
          <ErrorText error={start.error ?? stop.error ?? create.error} />
          {envs.length > 1 && env && (
            <label className="cloud-choice">
              <span className="sub">This chat works in</span>
              <select className="input" value={env.id} onChange={(e) => onChoose(e.target.value)}>
                {envs.map((e) => (
                  <option key={e.id} value={e.id}>
                    {e.name}{e.mine ? '' : ` (of ${e.owner})`}
                  </option>
                ))}
              </select>
            </label>
          )}
          {env && running && env.manage && (
            <>
              <Link className="menu-item" role="menuitem" to={`/cloud/${env.id}/terminal`} onClick={close}>
                <Terminal size={15} /> <span className="grow">Terminal</span>
              </Link>
              <Link className="menu-item" role="menuitem" to={`/cloud/${env.id}/files${folder ? `?path=${encodeURIComponent(folder.path)}` : ''}`} onClick={close}>
                <FolderOpen size={15} />
                <span className="grow">Files<div className="sub">{folder ? `in ${folder.name}` : 'the projects’ folder'}</div></span>
              </Link>
            </>
          )}
          {env && running && folder?.address && (
            <a className="menu-item" role="menuitem" href={folder.address} target="_blank" rel="noreferrer" onClick={close}>
              <Globe size={15} />
              <span className="grow">
                This chat’s app
                <div className="sub">{folder.address.replace(/^https?:\/\//, '').replace(/\/$/, '')} → port {folder.guestPort}</div>
              </span>
              <ExternalLink size={13} className="faint" />
            </a>
          )}
          {env && running && env.ports.length > 0 && (
            <>
              <div className="menu-label">More ports</div>
              {env.ports.map((p) =>
                p.kind === 'http' ? (
                  <a key={p.id} className="menu-item" role="menuitem" href={p.address} target="_blank" rel="noreferrer" onClick={close}>
                    <Globe size={15} />
                    <span className="grow">{p.name}<div className="sub">→ port {p.guestPort}</div></span>
                    <ExternalLink size={13} className="faint" />
                  </a>
                ) : (
                  <div key={p.id} className="menu-item static">
                    <Database size={15} />
                    <span className="grow">{p.name}<div className="sub"><code>{p.address}</code> → {p.guestPort}</div></span>
                    <CopyButton text={p.address} />
                  </div>
                ),
              )}
            </>
          )}
          {env && !running && !busy && <div className="sub" style={{ padding: '6px 10px' }}>Start it to open its terminal, files and apps.</div>}
          <div className="menu-foot">
            <Link to="/cloud" onClick={close}><Settings2 size={13} /> Environments, ports and sharing</Link>
          </div>
        </div>
      )}
    </div>
  )
}
