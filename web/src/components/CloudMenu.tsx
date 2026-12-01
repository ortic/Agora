import { useEffect, useRef, useState } from 'react'
import { Link } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ChevronDown, Database, ExternalLink, FolderOpen, Globe, Play, Server, Settings2, Square, Terminal } from 'lucide-react'
import { api, type CloudEnv, type CloudInfo } from '../api'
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
 * the project's own when it has one, otherwise the person's.
 */
export function CloudMenu({ projectId }: { projectId: string | null }) {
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
  const env = envs.find((e) => e.kind === 'project' && projectId && e.projectId === projectId) ?? envs.find((e) => e.kind === 'own')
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
        <span className="hide-narrow">Cloud</span>
        <ChevronDown size={15} />
      </button>
      {open && (
        <div className="menu right cloud" role="menu">
          <div className="cloud-head">
            <div className="grow">
              <div style={{ fontWeight: 600 }}>{env?.kind === 'project' ? `${env.projectName}'s environment` : 'Your environment'}</div>
              <div className="sub">{env ? STATUS[env.status] : 'not made yet'}</div>
            </div>
            {!env ? (
              <button className="btn small" disabled={create.isPending} onClick={() => create.mutate()}><Play size={13} /> Create</button>
            ) : running || busy ? (
              env.manage && <button className="btn small" disabled={stop.isPending || env.status === 'stopping'} onClick={() => stop.mutate()} title="Shut it down; its disk stays"><Square size={12} /> Stop</button>
            ) : (
              <button className="btn small" disabled={start.isPending} onClick={() => start.mutate()}><Play size={13} /> Start</button>
            )}
          </div>
          <ErrorText error={start.error ?? stop.error ?? create.error} />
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
            <Link to="/cloud" onClick={close}><Settings2 size={13} /> Environment, ports and settings</Link>
          </div>
        </div>
      )}
    </div>
  )
}
