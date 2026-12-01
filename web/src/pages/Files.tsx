import { useCallback, useRef, useState, type DragEvent } from 'react'
import { Link, useParams, useSearchParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowUp, ChevronLeft, Download, Eye, EyeOff, File, FileText, Folder, FolderPlus, Home, Link2, Pencil, RefreshCw, Trash2, Upload,
} from 'lucide-react'
import { ago, api, ApiError, type CloudInfo } from '../api'
import { Dialog, ErrorText } from '../ui'
import { gib } from './Cloud'

interface Entry {
  name: string
  kind: 'dir' | 'file' | 'link' | 'other'
  /** a link that leads to a folder */
  toDir: boolean
  size: number
  /** seconds since 1970 */
  modified: number
  mode: string
}

interface Listing {
  path: string
  entries: Entry[]
  truncated: boolean
  /** the projects' folder */
  home: string
}

interface UploadItem {
  key: string
  name: string
  dir: string
  size: number
  sent: number
  state: 'waiting' | 'sending' | 'done' | 'failed' | 'exists' | 'skipped'
  error?: string
}

const TEXT_MAX = 1024 * 1024
const join = (dir: string, name: string) => (dir.endsWith('/') ? dir + name : `${dir}/${name}`)
const parent = (p: string) => (p === '/' ? '/' : p.replace(/\/[^/]+\/?$/, '') || '/')
const isDir = (e: Entry) => e.kind === 'dir' || e.toDir
const size = (n: number) => (n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KiB` : gib(n))
const downloadUrl = (env: string, path: string) => `/api/cloud/envs/${env}/files/download?path=${encodeURIComponent(path)}`

function readHidden(): boolean {
  try {
    return localStorage.getItem('files.hidden') === '1'
  } catch {
    return false
  }
}

/** `/cloud/:id/files`: the environment's file system — look around, upload, download, rename, delete. */
export default function FilesPage() {
  const { id } = useParams()
  const [search, setSearch] = useSearchParams()
  const qc = useQueryClient()
  const info = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud') })
  const env = info.data?.envs.find((e) => e.id === id)
  const want = search.get('path') ?? ''
  const listing = useQuery({
    queryKey: ['files', id, want],
    queryFn: () => api.get<Listing>(`/cloud/envs/${id}/files${want ? `?path=${encodeURIComponent(want)}` : ''}`),
    enabled: env?.status === 'running',
    placeholderData: (prev) => prev,
    retry: false,
  })
  const l = listing.data
  const dir = l?.path ?? want
  const go = (p: string) => setSearch({ path: p })
  const refresh = () => qc.invalidateQueries({ queryKey: ['files', id] })

  const [hidden, setHiddenState] = useState(readHidden)
  const setHidden = (b: boolean) => {
    setHiddenState(b)
    try {
      localStorage.setItem('files.hidden', b ? '1' : '0')
    } catch {
      /* not kept */
    }
  }
  const [editingPath, setEditingPath] = useState<string | null>(null)
  const [newFolder, setNewFolder] = useState(false)
  const [renaming, setRenaming] = useState<Entry | null>(null)
  const [deleting, setDeleting] = useState<Entry | null>(null)
  const [viewing, setViewing] = useState<string | null>(null)
  const [creating, setCreating] = useState(false)
  const [dragOver, setDragOver] = useState(false)
  const picker = useRef<HTMLInputElement>(null)

  // uploads, one after the other
  const [uploads, setUploads] = useState<UploadItem[]>([])
  const files = useRef(new Map<string, globalThis.File>())
  const queue = useRef<UploadItem[]>([])
  const busy = useRef(false)
  const patch = (key: string, p: Partial<UploadItem>) => setUploads((us) => us.map((u) => (u.key === key ? { ...u, ...p } : u)))
  const send = useCallback(
    (item: UploadItem, replace: boolean) =>
      new Promise<void>((resolve) => {
        const file = files.current.get(item.key)!
        const xhr = new XMLHttpRequest()
        xhr.open('PUT', `/api/cloud/envs/${id}/files/upload?dir=${encodeURIComponent(item.dir)}&name=${encodeURIComponent(item.name)}${replace ? '&replace=true' : ''}`)
        xhr.setRequestHeader('x-agora', '1')
        xhr.upload.onprogress = (e) => patch(item.key, { sent: e.loaded })
        xhr.onload = () => {
          if (xhr.status === 204) {
            patch(item.key, { state: 'done', sent: item.size })
            files.current.delete(item.key)
          } else if (xhr.status === 409 && !replace) {
            patch(item.key, { state: 'exists' })
          } else {
            let msg = xhr.statusText || `error ${xhr.status}`
            try {
              msg = JSON.parse(xhr.responseText).message ?? msg
            } catch {
              /* not JSON */
            }
            patch(item.key, { state: 'failed', error: msg })
          }
          resolve()
        }
        xhr.onerror = () => {
          patch(item.key, { state: 'failed', error: 'the connection broke off' })
          resolve()
        }
        patch(item.key, { state: 'sending', sent: 0 })
        xhr.send(file)
      }),
    [id],
  )
  const pump = useCallback(async () => {
    if (busy.current) return
    busy.current = true
    try {
      for (let next = queue.current.shift(); next; next = queue.current.shift()) {
        await send(next, false)
        refresh()
      }
    } finally {
      busy.current = false
    }
  }, [send]) // eslint-disable-line react-hooks/exhaustive-deps
  const add = (list: FileList | globalThis.File[]) => {
    const items: UploadItem[] = []
    for (const f of Array.from(list)) {
      const key = `${Date.now()}-${Math.random()}`
      files.current.set(key, f)
      items.push({ key, name: f.name, dir, size: f.size, sent: 0, state: 'waiting' })
    }
    queue.current.push(...items)
    setUploads((us) => [...us.filter((u) => u.state !== 'done' && u.state !== 'skipped'), ...items])
    pump()
  }
  const replace = async (u: UploadItem) => {
    await send(u, true)
    refresh()
  }
  const onDrop = (e: DragEvent) => {
    e.preventDefault()
    setDragOver(false)
    if (e.dataTransfer.files.length) add(e.dataTransfer.files)
  }

  const open = (e: Entry) => {
    const p = join(dir, e.name)
    if (isDir(e)) go(p)
    else if (e.kind === 'file' && e.size <= TEXT_MAX) setViewing(p)
    else window.location.href = downloadUrl(id!, p)
  }

  const shown = (l?.entries ?? []).filter((e) => hidden || !e.name.startsWith('.'))
  const crumbs = dir.split('/').filter(Boolean)
  const notRunning = env && env.status !== 'running'

  return (
    <div className="page" onDragOver={(e) => { e.preventDefault(); setDragOver(true) }} onDragLeave={(e) => e.currentTarget === e.target && setDragOver(false)} onDrop={onDrop}>
      <div className="page-inner" style={{ maxWidth: 1100 }}>
        <div className="row" style={{ marginBottom: 8 }}>
          <Link to="/cloud" className="btn small ghost"><ChevronLeft size={14} /> Cloud environment</Link>
        </div>
        <div className="page-head" style={{ marginBottom: 10 }}>
          <div className="grow">
            <h1>Files</h1>
            <div className="muted">{env ? (env.kind === 'own' ? 'Your environment' : `The environment of ${env.projectName}`) : ''}</div>
          </div>
        </div>
        {notRunning && (
          <div className="banner">
            The environment isn't running. <Link to="/cloud">Start it</Link> to see its files.
          </div>
        )}
        {info.data && !env && <div className="banner error">There is no such environment, or you can't open it.</div>}

        {env?.status === 'running' && (
          <>
            <div className="files-bar">
              <button className="icon-btn" title="Up one folder" aria-label="Up one folder" disabled={dir === '/'} onClick={() => go(parent(dir))}>
                <ArrowUp size={16} />
              </button>
              <button className="icon-btn" title="The projects' folder" aria-label="The projects' folder" onClick={() => go(l?.home ?? '')}>
                <Home size={16} />
              </button>
              {editingPath !== null ? (
                <input
                  className="input grow"
                  autoFocus
                  value={editingPath}
                  aria-label="Folder"
                  onChange={(e) => setEditingPath(e.target.value)}
                  onBlur={() => setEditingPath(null)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && editingPath.trim()) {
                      go(editingPath.trim())
                      setEditingPath(null)
                    }
                    if (e.key === 'Escape') setEditingPath(null)
                  }}
                />
              ) : (
                <div className="crumbs grow" onDoubleClick={() => setEditingPath(dir)} title="Double-click to type a path">
                  <button className="crumb" onClick={() => go('/')}>/</button>
                  {crumbs.map((c, i) => (
                    <span key={i}>
                      <button className="crumb" onClick={() => go('/' + crumbs.slice(0, i + 1).join('/'))}>{c}</button>
                      {i < crumbs.length - 1 && <span className="faint">/</span>}
                    </span>
                  ))}
                  <button className="icon-btn" style={{ width: 24, height: 24, marginLeft: 4 }} title="Type a path" aria-label="Type a path" onClick={() => setEditingPath(dir)}>
                    <Pencil size={12} />
                  </button>
                </div>
              )}
              <button className="icon-btn" title="Refresh" aria-label="Refresh" onClick={refresh}>
                <RefreshCw size={15} className={listing.isFetching ? 'spin' : undefined} />
              </button>
            </div>
            <div className="row" style={{ gap: 6, margin: '10px 0' }}>
              <button className="btn small primary" onClick={() => picker.current?.click()}><Upload size={14} /> Upload</button>
              <input ref={picker} type="file" multiple hidden onChange={(e) => { if (e.target.files) add(e.target.files); e.target.value = '' }} />
              <button className="btn small" onClick={() => setNewFolder(true)}><FolderPlus size={14} /> New folder</button>
              <button className="btn small" onClick={() => setCreating(true)}><FileText size={14} /> New file</button>
              <span className="grow" />
              <button className="btn small ghost" onClick={() => setHidden(!hidden)} title={hidden ? 'Hide files starting with a dot' : 'Show files starting with a dot'}>
                {hidden ? <EyeOff size={14} /> : <Eye size={14} />} <span className="hide-narrow">{hidden ? 'Hide hidden' : 'Show hidden'}</span>
              </button>
              <a className="btn small ghost" href={downloadUrl(id!, dir)} title="Download this folder as a .tar.gz">
                <Download size={14} /> <span className="hide-narrow">Folder</span>
              </a>
            </div>

            <Uploads items={uploads} onReplace={replace} onSkip={(u) => patch(u.key, { state: 'skipped' })} onClear={() => setUploads((us) => us.filter((u) => u.state === 'sending' || u.state === 'waiting'))} />
            <ErrorText error={listing.error} />

            <div className={`table-wrap files${dragOver ? ' drop' : ''}`}>
              <table className="data">
                <thead>
                  <tr>
                    <th>Name</th>
                    <th className="num">Size</th>
                    <th className="hide-narrow">Modified</th>
                    <th className="hide-narrow">Mode</th>
                    <th aria-label="Actions" />
                  </tr>
                </thead>
                <tbody>
                  {shown.map((e) => (
                    <tr key={e.name}>
                      <td className="name">
                        <button className="file-link" onClick={() => open(e)} title={isDir(e) ? 'Open' : e.size <= TEXT_MAX ? 'Show' : 'Download'}>
                          {isDir(e) ? <Folder size={15} className="dir-icon" /> : e.kind === 'link' ? <Link2 size={15} /> : <File size={15} />}
                          <span>{e.name}</span>
                        </button>
                      </td>
                      <td className="num faint">{isDir(e) ? '' : size(e.size)}</td>
                      <td className="faint hide-narrow" title={new Date(e.modified * 1000).toLocaleString()}>{ago(new Date(e.modified * 1000).toISOString())}</td>
                      <td className="faint hide-narrow"><code>{e.mode}</code></td>
                      <td className="row-actions">
                        <a className="icon-btn" href={downloadUrl(id!, join(dir, e.name))} title={isDir(e) ? 'Download as .tar.gz' : 'Download'} aria-label={`Download ${e.name}`}>
                          <Download size={14} />
                        </a>
                        <button className="icon-btn" title="Rename or move" aria-label={`Rename ${e.name}`} onClick={() => setRenaming(e)}>
                          <Pencil size={14} />
                        </button>
                        <button className="icon-btn" title="Delete" aria-label={`Delete ${e.name}`} onClick={() => setDeleting(e)}>
                          <Trash2 size={14} />
                        </button>
                      </td>
                    </tr>
                  ))}
                  {l && shown.length === 0 && (
                    <tr>
                      <td colSpan={5} className="faint" style={{ padding: 20, textAlign: 'center' }}>
                        {l.entries.length ? 'Only hidden files here.' : 'This folder is empty. Drop files here to upload them.'}
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
            {l?.truncated && <div className="faint" style={{ fontSize: 13, marginTop: 6 }}>Only the first 5,000 entries are shown.</div>}
            <div className="faint" style={{ fontSize: 12.5, marginTop: 8 }}>
              Drop files anywhere on the page to upload them into this folder. You act as the environment's user (<code>agora</code>): files of other users may be read-only.
            </div>
          </>
        )}
      </div>
      {newFolder && <NameDialog title="New folder" label="Name" initial="" action="Create" onClose={() => setNewFolder(false)} run={(name) => api.post(`/cloud/envs/${id}/files/folder`, { path: join(dir, name) })} onDone={refresh} />}
      {renaming && (
        <NameDialog
          title={`Rename ${renaming.name}`}
          label="New name, or a path to move it to"
          initial={renaming.name}
          action="Rename"
          onClose={() => setRenaming(null)}
          run={(to) => api.post(`/cloud/envs/${id}/files/move`, { from: join(dir, renaming.name), to: to.startsWith('/') ? to : join(dir, to) })}
          onDone={refresh}
        />
      )}
      {deleting && <DeleteDialog env={id!} path={join(dir, deleting.name)} entry={deleting} onClose={() => setDeleting(null)} onDone={refresh} />}
      {viewing && <TextDialog env={id!} path={viewing} isNew={false} onClose={() => setViewing(null)} onDone={refresh} />}
      {creating && <TextDialog env={id!} path={join(dir, 'new-file.txt')} isNew onClose={() => setCreating(false)} onDone={refresh} />}
    </div>
  )
}

function Uploads({ items, onReplace, onSkip, onClear }: { items: UploadItem[]; onReplace: (u: UploadItem) => void; onSkip: (u: UploadItem) => void; onClear: () => void }) {
  if (!items.length) return null
  const finished = items.every((u) => u.state !== 'waiting' && u.state !== 'sending')
  return (
    <div className="card" style={{ padding: '8px 12px', marginBottom: 10 }}>
      {items.map((u) => (
        <div key={u.key} className="row" style={{ gap: 8, fontSize: 13, padding: '3px 0', flexWrap: 'wrap' }}>
          <Upload size={13} className="faint" />
          <span className="grow" style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{u.name}</span>
          {u.state === 'sending' && (
            <>
              <progress max={u.size || 1} value={u.sent} style={{ width: 120 }} />
              <span className="faint">{size(u.sent)} of {size(u.size)}</span>
            </>
          )}
          {u.state === 'waiting' && <span className="faint">waiting</span>}
          {u.state === 'done' && <span className="badge accent">uploaded</span>}
          {u.state === 'skipped' && <span className="faint">skipped</span>}
          {u.state === 'failed' && <span className="error-text">{u.error}</span>}
          {u.state === 'exists' && (
            <>
              <span className="faint">already there:</span>
              <button className="btn small" onClick={() => onReplace(u)}>Replace</button>
              <button className="btn small ghost" onClick={() => onSkip(u)}>Skip</button>
            </>
          )}
        </div>
      ))}
      {finished && (
        <div className="row" style={{ justifyContent: 'flex-end' }}>
          <button className="btn small ghost" onClick={onClear}>Clear</button>
        </div>
      )}
    </div>
  )
}

function NameDialog({ title, label, initial, action, onClose, run, onDone }: {
  title: string; label: string; initial: string; action: string; onClose: () => void; run: (name: string) => Promise<unknown>; onDone: () => void
}) {
  const [name, setName] = useState(initial)
  const m = useMutation({ mutationFn: () => run(name.trim()), onSuccess: () => { onDone(); onClose() } })
  return (
    <Dialog title={title} onClose={onClose}>
      <form onSubmit={(e) => { e.preventDefault(); if (name.trim()) m.mutate() }}>
        <label className="field">
          <span>{label}</span>
          <input className="input" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <ErrorText error={m.error} />
        <div className="actions">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button className="btn primary" disabled={m.isPending || !name.trim() || name.trim() === initial}>{action}</button>
        </div>
      </form>
    </Dialog>
  )
}

function DeleteDialog({ env, path, entry, onClose, onDone }: { env: string; path: string; entry: Entry; onClose: () => void; onDone: () => void }) {
  const m = useMutation({ mutationFn: () => api.del(`/cloud/envs/${env}/files?path=${encodeURIComponent(path)}`), onSuccess: () => { onDone(); onClose() } })
  return (
    <Dialog title={`Delete ${entry.name}?`} onClose={onClose}>
      <p>
        {entry.kind === 'dir' ? <>The folder <code>{path}</code> is deleted with everything in it.</> : <><code>{path}</code> is deleted.</>} This can't be undone.
      </p>
      <ErrorText error={m.error} />
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn danger" disabled={m.isPending} onClick={() => m.mutate()}>Delete</button>
      </div>
    </Dialog>
  )
}

/** A text file shown, changed and saved (or a new one written). */
function TextDialog({ env, path, isNew, onClose, onDone }: { env: string; path: string; isNew: boolean; onClose: () => void; onDone: () => void }) {
  const [target, setTarget] = useState(path)
  const text = useQuery({
    queryKey: ['file-text', env, path],
    queryFn: () => api.get<{ content: string }>(`/cloud/envs/${env}/files/text?path=${encodeURIComponent(path)}`),
    enabled: !isNew,
    retry: false,
    gcTime: 0,
  })
  const [draft, setDraft] = useState<string | null>(isNew ? '' : null)
  const content = draft ?? text.data?.content ?? ''
  const save = useMutation({
    mutationFn: () => api.put(`/cloud/envs/${env}/files/text`, { path: target, content }),
    onSuccess: () => {
      onDone()
      onClose()
    },
  })
  const notText = text.error instanceof ApiError
  const name = path.split('/').pop()
  return (
    <Dialog title={isNew ? 'New file' : name ?? path} onClose={onClose} wide>
      {isNew ? (
        <label className="field">
          <span>Path</span>
          <input className="input" value={target} onChange={(e) => setTarget(e.target.value)} />
        </label>
      ) : (
        <div className="faint" style={{ fontSize: 12.5, marginBottom: 8 }}><code>{path}</code></div>
      )}
      {text.isLoading && <div className="muted"><span className="spinner" /> Loading…</div>}
      {notText ? (
        <>
          <ErrorText error={text.error} />
          <div className="actions">
            <button className="btn" onClick={onClose}>Close</button>
            <a className="btn primary" href={downloadUrl(env, path)} onClick={onClose}><Download size={14} /> Download</a>
          </div>
        </>
      ) : (
        (isNew || text.data) && (
          <>
            <textarea
              className="input mono"
              rows={20}
              spellCheck={false}
              value={content}
              aria-label="Content"
              onChange={(e) => setDraft(e.target.value)}
              style={{ fontSize: 13, whiteSpace: 'pre', overflowWrap: 'normal', overflowX: 'auto' }}
            />
            <ErrorText error={save.error} />
            <div className="actions">
              {!isNew && <a className="btn ghost" href={downloadUrl(env, path)}><Download size={14} /> Download</a>}
              <span className="grow" />
              <button className="btn" onClick={onClose}>{draft === null ? 'Close' : 'Cancel'}</button>
              <button className="btn primary" disabled={save.isPending || (draft === null && !isNew) || !target.trim()} onClick={() => save.mutate()}>
                {save.isPending ? 'Saving…' : 'Save'}
              </button>
            </div>
          </>
        )
      )}
    </Dialog>
  )
}
