import { useRef, useState, type ReactNode } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { FileText, FolderKanban, Image, MessageSquarePlus, Plug, Plus, Server, Trash2, Upload, Users } from 'lucide-react'
import { ago, api, canAdmin, plural, type ChatSummary, type Me, type CloudEnv, type CloudInfo, type McpChoice, type McpServerInfo, type Project, type ProjectPrefs, type ProjectSummary } from '../api'
import { Dialog, ErrorText } from '../ui'

const size = (n: number) => (n >= 1e6 ? `${(n / 1e6).toFixed(1)} MB` : `${Math.max(1, Math.ceil(n / 1000))} kB`)

const sharedWith = (p: { access: string; mine: boolean; owner: string }) =>
  !p.mine ? `shared by ${p.owner}` : p.access === 'everyone' ? 'shared with everyone' : p.access === 'groups' ? 'shared with groups' : 'only you'

/** `/projects`: the person's projects and those shared with them. */
export function ProjectsPage() {
  const list = useQuery({ queryKey: ['projects'], queryFn: () => api.get<ProjectSummary[]>('/projects') })
  const [creating, setCreating] = useState(false)
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="page-head">
          <div className="grow">
            <h1>Projects</h1>
            <div className="muted">Chats that belong together, with instructions and files the model gets with every message.</div>
          </div>
          <button className="btn primary" onClick={() => setCreating(true)}>
            <Plus size={16} /> New project
          </button>
        </div>
        <ErrorText error={list.error} />
        {list.data?.length === 0 && (
          <div className="card muted">
            No projects yet. A project is worth making when you keep explaining the same background: put it in the project's instructions and files once, and every chat in the project starts with it.
          </div>
        )}
        <div className="project-grid">
          {list.data?.map((p) => (
            <Link key={p.id} to={`/projects/${p.id}`} className="project-card">
              <div className="name">
                <FolderKanban size={16} /> <span>{p.name}</span>
              </div>
              {p.description && <div className="muted desc">{p.description}</div>}
              <div className="faint meta">
                {plural(p.chats, 'chat')} · {plural(p.files, 'file')} · {sharedWith(p)}
              </div>
            </Link>
          ))}
        </div>
      </div>
      {creating && <CreateDialog onClose={() => setCreating(false)} />}
    </div>
  )
}

function CreateDialog({ onClose }: { onClose: () => void }) {
  const qc = useQueryClient()
  const navigate = useNavigate()
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [gitUrl, setGitUrl] = useState('')
  const create = useMutation({
    mutationFn: () => api.post<Project>('/projects', { name, description, gitUrl }),
    onSuccess: (p) => {
      qc.invalidateQueries({ queryKey: ['projects'] })
      navigate(`/projects/${p.id}`)
    },
  })
  return (
    <Dialog title="New project" onClose={onClose}>
      <label className="field">
        <span>Name</span>
        <input className="input" value={name} onChange={(e) => setName(e.target.value)} autoFocus maxLength={120} onKeyDown={(e) => e.key === 'Enter' && name.trim() && create.mutate()} />
      </label>
      <label className="field">
        <span>What it is for (optional)</span>
        <input className="input" value={description} onChange={(e) => setDescription(e.target.value)} maxLength={500} />
      </label>
      <label className="field">
        <span>Repository (optional)</span>
        <input className="input" value={gitUrl} onChange={(e) => setGitUrl(e.target.value)} placeholder="https://… or git@host:path" />
      </label>
      <ErrorText error={create.error} />
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={!name.trim() || create.isPending} onClick={() => create.mutate()}>Create</button>
      </div>
    </Dialog>
  )
}

function readBase64(f: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader()
    r.onerror = () => reject(new Error(`${f.name} could not be read`))
    r.onload = () => resolve(String(r.result).split(',')[1] ?? '')
    r.readAsDataURL(f)
  })
}

/** `/projects/{id}`: instructions, files, sharing and the person's chats in the project. */
export function ProjectPage({ me }: { me: Me }) {
  const { id } = useParams()
  const qc = useQueryClient()
  const navigate = useNavigate()
  const project = useQuery({ queryKey: ['project', id], queryFn: () => api.get<Project>(`/projects/${id}`) })
  const chats = useQuery({ queryKey: ['chats', 'project', id], queryFn: () => api.get<ChatSummary[]>(`/chats?project=${id}`) })
  const done = (p: Project) => {
    qc.setQueryData(['project', id], p)
    qc.invalidateQueries({ queryKey: ['projects'] })
    qc.invalidateQueries({ queryKey: ['chats'] })
  }
  const update = useMutation({ mutationFn: (b: Record<string, unknown>) => api.patch<Project>(`/projects/${id}`, b), onSuccess: done })
  const remove = useMutation({
    mutationFn: () => api.del(`/projects/${id}`),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['projects'] })
      qc.invalidateQueries({ queryKey: ['chats'] })
      navigate('/projects')
    },
  })
  const [uploadError, setUploadError] = useState<string | null>(null)
  const [uploading, setUploading] = useState(false)
  const removeFile = useMutation({ mutationFn: (file: string) => api.del<Project>(`/projects/${id}/files/${file}`), onSuccess: done })
  const picker = useRef<HTMLInputElement>(null)
  const cloud = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud'), staleTime: 60_000 })
  const mcpServers = useQuery({ queryKey: ['mcp-servers'], queryFn: () => api.get<McpServerInfo[]>('/mcp-servers'), staleTime: 60_000 })
  const setPrefs = useMutation({ mutationFn: (b: Partial<ProjectPrefs>) => api.put<Project>(`/projects/${id}/prefs`, b), onSuccess: done })

  async function upload(files: FileList | File[]) {
    setUploadError(null)
    setUploading(true)
    try {
      for (const f of Array.from(files)) {
        if (f.size > 21 * 1024 * 1024) throw new Error(`${f.name}: too large`)
        done(await api.post<Project>(`/projects/${id}/files`, { name: f.name, mediaType: f.type, data: await readBase64(f) }))
      }
    } catch (e) {
      setUploadError(e instanceof Error ? e.message : String(e))
    } finally {
      setUploading(false)
    }
  }

  if (project.isError) {
    return <div className="empty-state"><div className="inner"><h1>Project not found</h1><p className="muted">It may have been deleted, or is no longer shared with you.</p></div></div>
  }
  const p = project.data
  if (!p) return null
  const textChars = p.files.reduce((a, f) => a + (f.chars ?? 0), 0)
  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 900 }}>
        <div className="faint" style={{ fontSize: 13, marginBottom: 6 }}>
          <Link to="/projects">Projects</Link> /
        </div>
        <div className="page-head">
          <div className="grow" style={{ minWidth: 0 }}>
            {p.mine ? <Editable key={p.name} value={p.name} className="project-name" label="Project name" onSave={(name) => update.mutate({ name })} /> : <h1>{p.name}</h1>}
            {p.mine ? (
              <Editable key={p.description} value={p.description} className="muted" label="What it is for" placeholder="What it is for (optional)" onSave={(description) => update.mutate({ description })} />
            ) : (
              <div className="muted">{p.description}</div>
            )}
            <div className="faint" style={{ fontSize: 13, marginTop: 4 }}>{p.mine ? `Yours · ${sharedWith(p)}` : `Shared by ${p.owner}: you can use it, they change it`}</div>
          </div>
          <Link to={`/?project=${p.id}`} className="btn primary">
            <MessageSquarePlus size={16} /> New chat in this project
          </Link>
        </div>
        <ErrorText error={update.error} />

        <h2>Your chats in this project</h2>
        {chats.data?.length === 0 && <div className="faint">None yet.</div>}
        {!!chats.data?.length && (
          <div className="table-wrap">
            <table className="data">
              <tbody>
                {chats.data.map((c) => (
                  <tr key={c.id}>
                    <td><Link to={`/c/${c.id}`}>{c.title}</Link></td>
                    <td className="faint" style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>{ago(c.updatedAt)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <h2>Instructions</h2>
        {!me.allowUserSystemPrompt ? (
          <div className="banner">Your organization doesn't allow instructions of your own, so a project's instructions aren't given to the model. Its files are.</div>
        ) : p.mine ? (
          <Instructions key={p.instructions} initial={p.instructions} saving={update.isPending} onSave={(instructions) => update.mutate({ instructions })} />
        ) : p.instructions ? (
          <pre className="project-instructions">{p.instructions}</pre>
        ) : (
          <div className="faint">None.</div>
        )}

        <h2>Files</h2>
        <p className="muted" style={{ marginTop: 0 }}>
          The model gets all of them with every message in the project, so they count toward every answer's cost. Text files of any kind (Markdown, CSV, code), images and PDFs.
          {p.files.length > 0 && ` Text used: ${textChars.toLocaleString('en-US')} of ${p.limits.textChars.toLocaleString('en-US')} characters.`}
        </p>
        {p.files.length > 0 && (
          <div className="table-wrap" style={{ marginBottom: 10 }}>
            <table className="data">
              <tbody>
                {p.files.map((f) => (
                  <tr key={f.id}>
                    <td>
                      {f.chars == null && f.mediaType.startsWith('image/') ? <Image size={14} style={{ verticalAlign: -2, marginRight: 6 }} /> : <FileText size={14} style={{ verticalAlign: -2, marginRight: 6 }} />}
                      <a href={`/api/projects/${p.id}/files/${f.id}`} target="_blank" rel="noopener noreferrer">{f.name}</a>
                    </td>
                    <td className="faint" style={{ whiteSpace: 'nowrap' }}>{f.chars != null ? `${f.chars.toLocaleString('en-US')} characters` : f.mediaType === 'application/pdf' ? 'PDF' : 'image'}</td>
                    <td className="faint" style={{ whiteSpace: 'nowrap', textAlign: 'right' }}>{size(f.size)}</td>
                    {p.mine && (
                      <td style={{ textAlign: 'right', width: 40 }}>
                        <button className="icon-btn" title={`Remove ${f.name}`} aria-label={`Remove ${f.name}`} onClick={() => removeFile.mutate(f.id)}>
                          <Trash2 size={14} />
                        </button>
                      </td>
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {p.mine && (
          <div
            className="dropzone"
            onDragOver={(e) => e.preventDefault()}
            onDrop={(e) => {
              e.preventDefault()
              if (e.dataTransfer.files.length) upload(e.dataTransfer.files)
            }}
          >
            <input ref={picker} type="file" multiple hidden onChange={(e) => {
              if (e.target.files?.length) upload(e.target.files)
              e.target.value = ''
            }} />
            <button className="btn" disabled={uploading} onClick={() => picker.current?.click()}>
              <Upload size={15} /> {uploading ? 'Adding…' : 'Add files'}
            </button>
            <span className="faint">or drop them here</span>
          </div>
        )}
        {!p.mine && p.files.length === 0 && <div className="faint">None.</div>}
        {uploadError && <div className="banner error" style={{ marginTop: 10 }}>{uploadError}</div>}
        <ErrorText error={removeFile.error} />

        {(p.mine || p.gitUrl || p.envId || cloud.data?.available) && (
          <>
            <h2><Server size={16} style={{ verticalAlign: -2 }} /> On the server</h2>
            <p className="muted" style={{ marginTop: 0 }}>
              With <b>Server</b> on in the message box, models work on the project in a folder of a <Link to="/cloud">cloud environment</Link>: a virtual machine on the server
              that keeps running when your computer is off. The repository is cloned into that folder the first time.
            </p>
            {cloud.data && !cloud.data.available && (
              <div className="banner" style={{ marginBottom: 12 }}>
                Cloud environments aren't turned on for you yet, so the repository isn't used until they are.{' '}
                {canAdmin(me.user) ? <>Grant them in <Link to="/admin/cloud">Administration → Cloud</Link>.</> : 'Ask an administrator to grant them.'}
              </div>
            )}
            <div className="field">
              <span>Repository</span>
              {p.mine ? (
                <Editable
                  key={p.gitUrl ?? ''}
                  value={p.gitUrl ?? ''}
                  label="Repository"
                  placeholder="https://… or git@host:path (cloned into the folder the first time; optional)"
                  onSave={(gitUrl) => update.mutate({ gitUrl })}
                />
              ) : (
                <div className={p.gitUrl ? '' : 'faint'}>{p.gitUrl ? <code>{p.gitUrl}</code> : 'None: the folder starts empty.'}</div>
              )}
            </div>
            {cloud.data?.available && (
              <EnvChoice
                info={cloud.data}
                label={p.mine ? 'Environment' : 'Environment for your chats'}
                value={p.mine ? p.envId : p.prefs.envId}
                // what applies without a choice: for others the project's environment, when it is shared with them
                fallback={(!p.mine && cloud.data.envs.find((e) => e.id === p.envId)) || null}
                disabled={update.isPending || setPrefs.isPending}
                onChange={(envId) => (p.mine ? update.mutate({ envId }) : setPrefs.mutate({ envId }))}
              >
                {p.mine ? (
                  <>
                    New chats of the project work in it; a chat stays where it began unless you choose another in its Cloud menu. The people the project is shared with work in it
                    too when it is <Link to="/cloud">shared with them</Link>; otherwise in their own.
                    {p.access !== 'private' && cloud.data.envs.find((e) => e.id === p.envId)?.access === 'private' && (
                      <b> It isn't shared with anyone yet, so the others work in their own environments.</b>
                    )}
                  </>
                ) : (
                  'Your new chats in the project work in it; a chat stays where it began unless you choose another in its Cloud menu.'
                )}
              </EnvChoice>
            )}
            {cloud.data?.available && (
              <ServerPrefs
                key={p.prefs.autoAllow.join("\n")}
                prefs={p.prefs}
                ask={cloud.data.config.approval === 'ask'}
                personalAuto={cloud.data.config.personalAuto !== false}
                saving={setPrefs.isPending}
                onSave={(b) => setPrefs.mutate(b)}
              />
            )}
            <ErrorText error={setPrefs.error} />
          </>
        )}

        {!!mcpServers.data?.length && (
          <>
            <h2><Plug size={16} style={{ verticalAlign: -2 }} /> Tools of the organization</h2>
            <p className="muted" style={{ marginTop: 0 }}>For your own chats in this project: which calls of the organization's MCP servers run without asking you first.</p>
            <McpPrefs servers={mcpServers.data} prefs={p.prefs} saving={setPrefs.isPending} onSave={(autoMcp) => setPrefs.mutate({ autoMcp })} />
            <ErrorText error={setPrefs.error} />
          </>
        )}

        {p.mine && (
          <>
            <h2><Users size={16} style={{ verticalAlign: -2 }} /> Sharing</h2>
            <p className="muted" style={{ marginTop: 0 }}>
              People you share with can read the instructions and files and start chats of their own in the project. Nobody sees another person's chats, and only you can change the project.
            </p>
            {(['private', 'everyone', 'groups'] as const).map((a) => (
              <label key={a} className="check" style={{ marginBottom: 6 }}>
                <input type="radio" name="access" checked={p.access === a} onChange={() => update.mutate({ access: a })} disabled={a === 'groups' && !p.groups?.length} />
                <span>
                  {a === 'private' ? 'Only me' : a === 'everyone' ? 'Everyone in the organization' : 'Members of these groups'}
                  {a === 'groups' && !p.groups?.length && <span className="faint"> (you are in no group)</span>}
                </span>
              </label>
            ))}
            {p.access === 'groups' && (
              <div className="row" style={{ margin: '4px 0 0 24px' }}>
                {p.groups?.map((g) => {
                  const on = !!p.groupIds?.includes(g.id)
                  return (
                    <label key={g.id} className="check" style={{ marginBottom: 0 }}>
                      <input
                        type="checkbox"
                        checked={on}
                        onChange={() => update.mutate({ groupIds: on ? p.groupIds!.filter((x) => x !== g.id) : [...(p.groupIds ?? []), g.id] })}
                      />
                      {g.name}
                    </label>
                  )
                })}
              </div>
            )}

            <h2>Delete</h2>
            <button
              className="btn danger"
              onClick={() => {
                if (confirm(`Delete the project “${p.name}” with its instructions and files? Its chats stay, without the project.`)) remove.mutate()
              }}
            >
              <Trash2 size={15} /> Delete this project
            </button>
            <ErrorText error={remove.error} />
          </>
        )}
      </div>
    </div>
  )
}

/** Which cloud environment the project's chats work in (for its owner), or the person's own in it. */
function EnvChoice({ info, label, value, fallback, disabled, onChange, children }: {
  info: CloudInfo
  label: string
  value: string | null
  fallback: CloudEnv | null
  disabled: boolean
  onChange: (envId: string) => void
  children: ReactNode
}) {
  // nothing to choose from with one environment and none chosen
  if (info.envs.length < 2 && !value) return null
  const mine = info.envs.find((e) => e.id === info.defaultEnvId)
  return (
    <label className="field" style={{ marginTop: 10 }}>
      <span>{label}</span>
      <select className="input" value={value ?? ''} disabled={disabled} onChange={(e) => onChange(e.target.value)}>
        <option value="">
          {fallback ? `The project's: ${fallback.name} (of ${fallback.owner})` : label === 'Environment' ? "Each person's default" : `My default${mine ? `: ${mine.name}` : ''}`}
        </option>
        {info.envs.map((e) => (
          <option key={e.id} value={e.id}>
            {e.name}{e.mine ? '' : ` (of ${e.owner})`}
          </option>
        ))}
        {value && !info.envs.some((e) => e.id === value) && <option value={value}>(one you can't work in any more)</option>}
      </select>
      <div className="hint">{children}</div>
    </label>
  )
}

/** The person's own choices for their chats in the project: Server on by default, and what runs without asking. */
function ServerPrefs({ prefs, ask, personalAuto, saving, onSave }: { prefs: ProjectPrefs; ask: boolean; personalAuto: boolean; saving: boolean; onSave: (b: Partial<ProjectPrefs>) => void }) {
  const initial = prefs.autoAllow.join('\n')
  const [rules, setRules] = useState(initial)
  const rulesOf = (s: string) => s.split('\n').map((r) => r.trim()).filter(Boolean)
  return (
    <div style={{ marginTop: 14 }}>
      <div className="faint" style={{ fontSize: 13, marginBottom: 6 }}>For your own chats in this project</div>
      <label className="check">
        <input type="checkbox" checked={prefs.cloudDefault} disabled={saving} onChange={(e) => onSave({ cloudDefault: e.target.checked })} />
        <span>New chats start with <b>Server</b> on</span>
      </label>
      {!ask ? (
        <div className="muted" style={{ marginTop: 6 }}>Commands and file changes run without asking (set by an administrator).</div>
      ) : personalAuto ? (
        <>
          <label className="check">
            <input type="checkbox" checked={prefs.autoFiles} disabled={saving} onChange={(e) => onSave({ autoFiles: e.target.checked })} />
            <span>File changes run without asking</span>
          </label>
          <label className="field" style={{ marginTop: 8 }}>
            <span>Commands that run without asking</span>
            <select className="input" value={prefs.autoCommands} disabled={saving} onChange={(e) => onSave({ autoCommands: e.target.value as ProjectPrefs['autoCommands'] })}>
              <option value="none">None: I confirm each one</option>
              <option value="listed">Those beginning like one I list</option>
              <option value="all">All</option>
            </select>
          </label>
          {prefs.autoCommands === 'listed' && (
            <div className="field">
              <span>One per line</span>
              <textarea
                className="input"
                rows={5}
                value={rules}
                aria-label="Commands that run without asking"
                placeholder={'git status\ngit diff\ncargo test\nnpm run build'}
                onChange={(e) => setRules(e.target.value)}
              />
              <div className="faint" style={{ fontSize: 13 }}>
                <code>cargo test</code> covers <code>cargo test --release</code>, not <code>cargo testx</code>. Every part of a line (between <code>&amp;&amp;</code>, <code>;</code>, <code>|</code>) has to be covered;
                lines with <code>$(…)</code>, backticks or output written to a file are always asked about.
              </div>
              <div className="row" style={{ marginTop: 8 }}>
                <button className="btn primary" disabled={saving || rules === initial} onClick={() => onSave({ autoAllow: rulesOf(rules) })}>Save commands</button>
                {rules !== initial && <span className="faint">not saved yet</span>}
              </div>
            </div>
          )}
          {prefs.autoCommands === 'all' && <div className="banner" style={{ marginTop: 6 }}>Every command the model chooses runs in the environment without you seeing it first.</div>}
        </>
      ) : null}
    </div>
  )
}

/** Per MCP server the person may use: which of its calls run without asking in their chats of the project. */
function McpPrefs({ servers, prefs, saving, onSave }: { servers: McpServerInfo[]; prefs: ProjectPrefs; saving: boolean; onSave: (b: Record<string, McpChoice>) => void }) {
  return (
    <div>
      {servers.map((s) => (
        <label key={s.id} className="field">
          <span>{s.name}</span>
          {s.approval === 'auto' ? (
            <div className="muted">Runs without asking (set by an administrator).</div>
          ) : s.approval === 'always' ? (
            <div className="muted">Asks before each call (set by an administrator).</div>
          ) : (
            <select className="input" value={prefs.autoMcp?.[s.id] ?? 'ask'} disabled={saving} onChange={(e) => onSave({ [s.id]: e.target.value as McpChoice })}>
              <option value="ask">Ask: I confirm each call</option>
              <option value="read">Read-only tools run without asking (those the server marks so)</option>
              <option value="all">All its tools run without asking</option>
            </select>
          )}
          {s.description && <div className="hint">{s.description}</div>}
        </label>
      ))}
      {servers.some((s) => prefs.autoMcp?.[s.id] === 'all' && s.approval === 'ask') && (
        <div className="banner">Every call the model chooses on a server set to <b>All</b> runs without you seeing it first, including those that change or send something.</div>
      )}
    </div>
  )
}

function Instructions({ initial, saving, onSave }: { initial: string; saving: boolean; onSave: (s: string) => void }) {
  const [s, setS] = useState(initial)
  return (
    <>
      <textarea
        className="input"
        rows={7}
        value={s}
        aria-label="Project instructions"
        onChange={(e) => setS(e.target.value)}
        placeholder="What the model should know and do in every chat of this project: the goal, who it is for, how to answer."
      />
      <div className="row" style={{ marginTop: 8 }}>
        <button className="btn primary" disabled={saving || s === initial} onClick={() => onSave(s)}>Save instructions</button>
        {s !== initial && <span className="faint">not saved yet</span>}
      </div>
    </>
  )
}

/** Text that turns into an input when clicked. */
function Editable({ value, onSave, className, label, placeholder }: { value: string; onSave: (s: string) => void; className?: string; label: string; placeholder?: string }) {
  const [editing, setEditing] = useState(false)
  const [s, setS] = useState(value)
  if (!editing) {
    return (
      <button className={`editable ${className ?? ''}`} title={`Change: ${label.toLowerCase()}`} onClick={() => setEditing(true)}>
        {value || <span className="faint">{placeholder}</span>}
      </button>
    )
  }
  return (
    <input
      className="input"
      autoFocus
      value={s}
      aria-label={label}
      onChange={(e) => setS(e.target.value)}
      onBlur={() => {
        setEditing(false)
        if (s.trim() !== value && (s.trim() || placeholder)) onSave(s)
      }}
      onKeyDown={(e) => {
        if (e.key === 'Enter') (e.target as HTMLInputElement).blur()
        if (e.key === 'Escape') {
          setS(value)
          setEditing(false)
        }
      }}
    />
  )
}
