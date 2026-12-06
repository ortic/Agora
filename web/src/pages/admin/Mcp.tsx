import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, plural } from '../../api'
import { Dialog, ErrorText } from '../../ui'
import { AccessPicker, lines, parsePairs, ToolActivity, useGroups, type Group } from './Desktop'
import { MCP_CATALOGUE, type CatalogueEntry } from './mcpCatalogue'

interface McpServer {
  id: string
  name: string
  kind: 'mcp_stdio' | 'mcp_http'
  description: string | null
  config: { command?: string; args?: string[]; url?: string; tokenHeader?: string; tokenPrefix?: string; tokenHelp?: string; scope?: string; clientId?: string }
  /** names of the stored environment variables and headers (their values are never shown) */
  envKeys: string[]
  headerKeys: string[]
  tools: string[]
  approval: 'ask' | 'auto' | 'always'
  enabled: boolean
  access: 'all' | 'groups'
  groupIds: string[]
  /** the models its tools are offered to (empty: all) */
  modelIds: string[]
  /** server: the organization's credentials; token / oauth: each person connects their own */
  auth: 'server' | 'token' | 'oauth'
  hasClientSecret: boolean
  connectedPeople: number
}

interface ModelOption {
  id: string
  displayName: string
  providerName: string
  enabled: boolean
}

interface RemoteTool {
  name: string
  description: string
  readOnly: boolean
}

/** Admin → MCP servers: tools of the organization's services, run by the server, in every chat. */
export function McpAdmin({ admin }: { admin: boolean }) {
  const list = useQuery({ queryKey: ['admin-mcp'], queryFn: () => api.get<McpServer[]>('/admin/mcp-servers'), enabled: admin })
  const groups = useGroups()
  const models = useQuery({ queryKey: ['admin-models'], queryFn: () => api.get<ModelOption[]>('/admin/models'), enabled: admin })
  const [editing, setEditing] = useState<McpServer | 'new' | null>(null)
  const [picking, setPicking] = useState(false)
  const [preset, setPreset] = useState<CatalogueEntry | null>(null)
  return (
    <>
      {admin && (
        <>
          <div className="row">
            <h2 className="grow">MCP servers</h2>
            <button className="btn" onClick={() => setPicking(true)}>Add a server</button>
          </div>
          <p className="muted" style={{ marginTop: 0 }}>
            Model Context Protocol servers the Agora server connects to: ticket systems, CRMs, databases, internal APIs. Their tools are offered to models in
            every chat (the web app included) of the people you grant them to, who switch them on and off in the chat. Every call is recorded. For servers on
            people's own computers, use local connectors under Desktop.
          </p>
          <ErrorText error={list.error} />
          {(list.data?.length ?? 0) > 0 && (
            <div className="table-wrap">
              <table className="data">
                <tbody>
                  {list.data!.map((c) => (
                    <tr key={c.id}>
                      <td>
                        <strong>{c.name}</strong> <span className="badge">{c.kind === 'mcp_stdio' ? 'program' : 'URL'}</span>
                        {!c.enabled && <span className="badge danger" style={{ marginLeft: 4 }}>off</span>}
                        <div className="faint mono" style={{ overflowWrap: 'anywhere' }}>{c.kind === 'mcp_stdio' ? [c.config.command, ...(c.config.args ?? [])].join(' ') : c.config.url}</div>
                      </td>
                      <td>
                        {c.access === 'all' ? <span className="badge accent">everyone</span> : <span className="badge warn">{c.groupIds.length} groups</span>}{' '}
                        <span className="badge">{c.approval === 'auto' ? 'runs without asking' : c.approval === 'always' ? 'always asks first' : 'asks first'}</span>{' '}
                        {c.modelIds.length > 0 && <span className="badge warn" title={c.modelIds.map((id) => models.data?.find((m) => m.id === id)?.displayName ?? 'a removed model').join(', ')}>{plural(c.modelIds.length, 'model')} only</span>}{' '}
                        {c.auth !== 'server' && <span className="badge accent">{c.auth === 'oauth' ? 'people sign in' : 'people’s own tokens'}: {c.connectedPeople} connected</span>}
                      </td>
                      <td className="faint">{c.tools.length ? `${plural(c.tools.length, 'tool')} allowed` : 'all its tools'}</td>
                      <td style={{ textAlign: 'right' }}><button className="btn small ghost" onClick={() => setEditing(c)}>Edit</button></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {list.data?.length === 0 && <p className="faint">No MCP servers yet.</p>}
        </>
      )}
      <h2 style={{ marginTop: admin ? 24 : 0 }}>Tool activity</h2>
      <ToolActivity only="mcp" />
      {picking && (
        <CatalogueDialog
          onPick={(p) => {
            setPreset(p)
            setPicking(false)
            setEditing('new')
          }}
          onClose={() => setPicking(false)}
        />
      )}
      {editing && (
        <ServerDialog
          c={editing === 'new' ? null : editing}
          preset={editing === 'new' ? preset : null}
          groups={groups.data ?? []}
          models={models.data ?? []}
          onClose={() => {
            setEditing(null)
            setPreset(null)
          }}
        />
      )}
    </>
  )
}

/** Add a server: one of the well-known ones, filled in, or an empty form. */
function CatalogueDialog({ onPick, onClose }: { onPick: (p: CatalogueEntry | null) => void; onClose: () => void }) {
  const signIn = { server: 'organization’s credentials', token: 'each person’s own token', oauth: 'each person signs in' }
  return (
    <Dialog title="Add an MCP server" onClose={onClose} wide>
      <p className="muted" style={{ marginTop: 0 }}>Start from a well-known server (everything stays editable), or fill in your own.</p>
      <div className="table-wrap" style={{ maxHeight: 420, overflowY: 'auto' }}>
        <table className="data">
          <tbody>
            {MCP_CATALOGUE.map((p) => (
              <tr key={p.name} style={{ cursor: 'pointer' }} onClick={() => onPick(p)}>
                <td>
                  <strong>{p.name}</strong> <span className="badge">{p.kind === 'mcp_stdio' ? 'program' : 'URL'}</span>
                  <div className="faint" style={{ fontSize: 13 }}>{p.description}</div>
                </td>
                <td className="faint" style={{ fontSize: 13, whiteSpace: 'nowrap' }}>{signIn[p.auth]}</td>
                <td style={{ textAlign: 'right' }}><button className="btn small">Use</button></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" onClick={() => onPick(null)}>Another server…</button>
      </div>
    </Dialog>
  )
}

/** Stored secrets: their names, and a way to replace them (values are never sent back). */
function SecretField(props: { label: string; stored: string[]; value: string | null; onChange: (v: string | null) => void; placeholder: string; sep: string }) {
  const replacing = props.value !== null
  return (
    <label className="field">
      <span>{props.label}</span>
      {replacing ? (
        <textarea className="input mono" rows={3} value={props.value!} onChange={(e) => props.onChange(e.target.value)} placeholder={props.placeholder} />
      ) : (
        <div className="row" style={{ gap: 8 }}>
          <span className="faint grow mono" style={{ overflowWrap: 'anywhere' }}>{props.stored.length ? props.stored.map((k) => `${k}${props.sep}••••`).join(', ') : 'none'}</span>
          <button type="button" className="btn small" onClick={() => props.onChange('')}>{props.stored.length ? 'Replace' : 'Add'}</button>
        </div>
      )}
      <div className="hint">Stored encrypted; never shown again.{replacing && props.stored.length > 0 && ' What you enter replaces all stored values.'}</div>
    </label>
  )
}

function ServerDialog({ c, preset, groups, models, onClose }: { c: McpServer | null; preset: CatalogueEntry | null; groups: Group[]; models: ModelOption[]; onClose: () => void }) {
  const qc = useQueryClient()
  const p = preset
  const [f, setF] = useState({
    name: c?.name ?? p?.name ?? '',
    description: c?.description ?? p?.description ?? '',
    kind: c?.kind ?? p?.kind ?? ('mcp_http' as McpServer['kind']),
    command: c?.config.command ?? p?.command ?? '',
    args: (c?.config.args ?? p?.args ?? []).join('\n'),
    url: c?.config.url ?? p?.url ?? '',
    // null: keep what is stored
    env: c ? null : ((p?.kind === 'mcp_stdio' ? (p.secretsTemplate ?? '') : '') as string | null),
    headers: c ? null : ((p?.kind === 'mcp_http' ? (p.secretsTemplate ?? '') : '') as string | null),
    auth: c?.auth ?? p?.auth ?? ('server' as McpServer['auth']),
    tokenHeader: c?.config.tokenHeader ?? p?.tokenHeader ?? '',
    tokenPrefix: c?.config.tokenPrefix ?? '',
    tokenHelp: c?.config.tokenHelp ?? p?.tokenHelp ?? '',
    scope: c?.config.scope ?? '',
    clientId: c?.config.clientId ?? '',
    // null: keep what is stored
    clientSecret: null as string | null,
    some: (c?.tools.length ?? 0) > 0,
    tools: new Set(c?.tools ?? []),
    toolText: (c?.tools ?? []).join('\n'),
    approval: c?.approval ?? p?.approval ?? ('ask' as McpServer['approval']),
    enabled: c?.enabled ?? true,
    access: c?.access ?? ('groups' as McpServer['access']),
    groupIds: new Set(c?.groupIds ?? []),
    someModels: (c?.modelIds.length ?? 0) > 0,
    modelIds: new Set(c?.modelIds ?? []),
  })
  const [found, setFound] = useState<RemoteTool[] | null>(null)
  const settings = () => ({
    name: f.name.trim(),
    kind: f.kind,
    // args keep their inner spaces: one argument per line
    config:
      f.kind === 'mcp_stdio'
        ? { command: f.command.trim(), args: f.args.split('\n').filter((l) => l.trim()) }
        : {
            url: f.url.trim(),
            ...(f.auth === 'token' ? { tokenHeader: f.tokenHeader, tokenPrefix: f.tokenPrefix, tokenHelp: f.tokenHelp } : {}),
            ...(f.auth === 'oauth' ? { scope: f.scope, clientId: f.clientId } : {}),
          },
    auth: f.kind === 'mcp_stdio' ? 'server' : f.auth,
    ...(f.clientSecret !== null && f.auth === 'oauth' ? { clientSecret: f.clientSecret } : {}),
    ...(f.kind === 'mcp_stdio' ? (f.env !== null ? { env: parsePairs(f.env, '=') } : {}) : f.headers !== null ? { headers: parsePairs(f.headers, ':') } : {}),
  })
  const allowed = () => (!f.some ? [] : found ? [...f.tools].filter((t) => found.some((x) => x.name === t)) : lines(f.toolText))
  const done = () => {
    qc.invalidateQueries({ queryKey: ['admin-mcp'] })
    qc.invalidateQueries({ queryKey: ['mcp-servers'] })
    onClose()
  }
  const check = useMutation({
    mutationFn: () => api.post<{ ok: boolean; tools?: RemoteTool[]; error?: string }>('/admin/mcp-servers/check', { ...settings(), id: c?.id }),
    onSuccess: (r) => {
      if (!r.ok) return
      setFound(r.tools ?? [])
      // what was typed before the list was known stays chosen
      if (f.some && f.tools.size === 0) setF({ ...f, tools: new Set(lines(f.toolText)) })
    },
  })
  const save = useMutation({
    mutationFn: () => {
      const body = {
        ...settings(),
        description: f.description,
        tools: allowed(),
        approval: f.approval,
        enabled: f.enabled,
        access: f.access,
        groupIds: [...f.groupIds],
        modelIds: f.someModels ? [...f.modelIds] : [],
      }
      return c ? api.patch(`/admin/mcp-servers/${c.id}`, body) : api.post('/admin/mcp-servers', body)
    },
    onSuccess: done,
  })
  const remove = useMutation({ mutationFn: () => api.del(`/admin/mcp-servers/${c!.id}`), onSuccess: done })
  const ready = f.name.trim() && (f.kind === 'mcp_stdio' ? f.command.trim() : f.url.trim()) && !(f.some && allowed().length === 0) && !(f.someModels && f.modelIds.size === 0)
  return (
    <Dialog title={c ? `Edit ${c.name}` : p ? `Add ${p.name}` : 'Add an MCP server'} onClose={onClose} wide>
      <div className="two-col">
        <label className="field"><span>Name (shown to people and the model)</span><input className="input" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} autoFocus={!c} /></label>
        <label className="field">
          <span>Kind</span>
          <select className="input" value={f.kind} onChange={(e) => setF({ ...f, kind: e.target.value as McpServer['kind'] })}>
            <option value="mcp_http">MCP server at a URL</option>
            <option value="mcp_stdio">MCP server the Agora server starts (a program)</option>
          </select>
        </label>
      </div>
      <label className="field">
        <span>What it's for</span>
        <input className="input" value={f.description} onChange={(e) => setF({ ...f, description: e.target.value })} placeholder="e.g. tickets in Jira, the CRM's customers and deals, the reporting database (read-only)" />
        <div className="hint">Helps the model decide when to use it.</div>
      </label>
      {f.kind === 'mcp_stdio' ? (
        <>
          <label className="field">
            <span>Command</span>
            <input className="input mono" value={f.command} onChange={(e) => setF({ ...f, command: e.target.value })} placeholder="npx" />
            <div className="hint">Runs on the Agora server, as its user, in a folder of its own, with none of the server's environment except PATH and HOME. It has to be installed there.</div>
          </label>
          <div className="two-col">
            <label className="field"><span>Arguments (one per line)</span><textarea className="input mono" rows={3} value={f.args} onChange={(e) => setF({ ...f, args: e.target.value })} placeholder={'-y\n@modelcontextprotocol/server-github'} /></label>
            <SecretField label="Environment (KEY=VALUE per line)" stored={c?.envKeys ?? []} value={f.env} onChange={(env) => setF({ ...f, env })} placeholder="GITHUB_TOKEN=…" sep="=" />
          </div>
        </>
      ) : (
        <div className="two-col">
          <label className="field">
            <span>URL</span>
            <input className="input mono" value={f.url} onChange={(e) => setF({ ...f, url: e.target.value })} placeholder="https://mcp.example.com/mcp" />
            <div className="hint">Streamable HTTP. Reached from the Agora server.</div>
          </label>
          <SecretField label={f.auth === 'server' ? 'Headers (Name: value per line)' : 'Headers for everyone (optional; Name: value per line)'} stored={c?.headerKeys ?? []} value={f.headers} onChange={(headers) => setF({ ...f, headers })} placeholder="Authorization: Bearer …" sep=": " />
        </div>
      )}
      {p?.note && <p className="hint" style={{ marginTop: -6 }}>{p.note}</p>}
      {f.kind === 'mcp_http' && (
        <label className="field">
          <span>Sign-in</span>
          <select className="input" value={f.auth} onChange={(e) => setF({ ...f, auth: e.target.value as McpServer['auth'] })}>
            <option value="server">The organization's credentials (the headers above), shared by everyone</option>
            <option value="token">Each person pastes a token of their own</option>
            <option value="oauth">Each person signs in with their account (OAuth)</option>
          </select>
          {c && c.auth !== f.auth && c.connectedPeople > 0 && <div className="hint">Saving signs out the {c.connectedPeople} people who connected it.</div>}
        </label>
      )}
      {f.kind === 'mcp_http' && f.auth === 'token' && (
        <div className="two-col">
          <label className="field">
            <span>Where people create a token (optional)</span>
            <input className="input mono" value={f.tokenHelp} onChange={(e) => setF({ ...f, tokenHelp: e.target.value })} placeholder="https://example.com/settings/tokens" />
          </label>
          <label className="field">
            <span>Sent as</span>
            <div className="row" style={{ gap: 8 }}>
              <input className="input mono" value={f.tokenHeader} onChange={(e) => setF({ ...f, tokenHeader: e.target.value })} placeholder="Authorization" />
              <input className="input mono" value={f.tokenPrefix} onChange={(e) => setF({ ...f, tokenPrefix: e.target.value })} placeholder={!f.tokenHeader || f.tokenHeader.toLowerCase() === 'authorization' ? 'Bearer ' : 'prefix'} />
            </div>
            <div className="hint">Header and prefix; by default “Authorization: Bearer &lt;token&gt;”.</div>
          </label>
        </div>
      )}
      {f.kind === 'mcp_http' && f.auth === 'oauth' && (
        <>
          <div className="two-col">
            <label className="field">
              <span>Client ID (optional)</span>
              <input className="input mono" value={f.clientId} onChange={(e) => setF({ ...f, clientId: e.target.value })} placeholder="registered by Agora itself" />
              <div className="hint">Empty: Agora registers itself (dynamic client registration). Otherwise register Agora with the redirect URI {`${window.location.origin}/api/mcp/oauth/callback`}.</div>
            </label>
            {f.clientId.trim() ? (
              <label className="field">
                <span>Client secret</span>
                {f.clientSecret === null ? (
                  <div className="row" style={{ gap: 8 }}>
                    <span className="faint grow">{c?.hasClientSecret ? '••••' : 'none'}</span>
                    <button type="button" className="btn small" onClick={() => setF({ ...f, clientSecret: '' })}>{c?.hasClientSecret ? 'Replace' : 'Add'}</button>
                  </div>
                ) : (
                  <input className="input mono" type="password" value={f.clientSecret} onChange={(e) => setF({ ...f, clientSecret: e.target.value })} autoComplete="off" />
                )}
                <div className="hint">Stored encrypted; never shown again. Empty for a public client.</div>
              </label>
            ) : (
              <label className="field">
                <span>Scopes (optional)</span>
                <input className="input mono" value={f.scope} onChange={(e) => setF({ ...f, scope: e.target.value })} placeholder="the ones the server names" />
              </label>
            )}
          </div>
          {f.clientId.trim() && (
            <label className="field">
              <span>Scopes (optional)</span>
              <input className="input mono" value={f.scope} onChange={(e) => setF({ ...f, scope: e.target.value })} placeholder="the ones the server names" />
            </label>
          )}
        </>
      )}
      <div className="hint" style={{ marginTop: -6, marginBottom: 12 }}>
        {f.kind === 'mcp_http' && f.auth !== 'server'
          ? 'People connect their account under Settings → Tools of your services; the tools are offered to them once they have, and act with their permissions.'
          : 'Everyone who may use the server acts with these credentials: give it an account with only the access those people should have.'}
      </div>

      <h3>Tools</h3>
      <div className="row" style={{ gap: 10, marginBottom: 10 }}>
        <button className="btn" disabled={check.isPending || !(f.kind === 'mcp_stdio' ? f.command.trim() : f.url.trim())} onClick={() => check.mutate()}>
          {check.isPending ? 'Connecting…' : found ? 'Check again' : 'Check the connection'}
        </button>
        {found && <span className="badge accent">connected: {found.length} tools</span>}
        {check.data && !check.data.ok && <span className="error-text" style={{ fontSize: 13 }}>{check.data.error}</span>}
        <ErrorText error={check.error} />
      </div>
      <div className="row" style={{ gap: 18 }}>
        <label className="check"><input type="radio" name="mcp-some" checked={!f.some} onChange={() => setF({ ...f, some: false })} /> All its tools (also ones it adds later)</label>
        <label className="check"><input type="radio" name="mcp-some" checked={f.some} onChange={() => setF({ ...f, some: true })} /> Only these</label>
      </div>
      {f.some &&
        (found ? (
          <div style={{ maxHeight: 260, overflowY: 'auto', marginBottom: 12 }}>
            {found.map((t) => (
              <label key={t.name} className="check" style={{ marginBottom: 6 }}>
                <input
                  type="checkbox"
                  checked={f.tools.has(t.name)}
                  onChange={(e) => {
                    const s = new Set(f.tools)
                    if (e.target.checked) s.add(t.name)
                    else s.delete(t.name)
                    setF({ ...f, tools: s })
                  }}
                />
                <span>
                  <span className="mono">{t.name}</span> {t.readOnly && <span className="badge">reads only</span>}
                  {t.description && <div className="faint" style={{ fontSize: 13 }}>{t.description.length > 220 ? `${t.description.slice(0, 220)}…` : t.description}</div>}
                </span>
              </label>
            ))}
            {found.length === 0 && <span className="faint">The server lists no tools.</span>}
          </div>
        ) : (
          <label className="field">
            <span>Tool names (one per line)</span>
            <textarea className="input mono" rows={3} value={f.toolText} onChange={(e) => setF({ ...f, toolText: e.target.value })} />
            <div className="hint">As the server lists them. Check the connection to pick them from a list.</div>
          </label>
        ))}
      <div className="two-col">
        <label className="field">
          <span>Before a tool runs</span>
          <select className="input" value={f.approval} onChange={(e) => setF({ ...f, approval: e.target.value as McpServer['approval'] })}>
            <option value="ask">The person allows each call (they may choose per project not to be asked)</option>
            <option value="always">The person allows each call, always</option>
            <option value="auto">Run without asking</option>
          </select>
        </label>
        <label className="check" style={{ alignSelf: 'center' }}><input type="checkbox" checked={f.enabled} onChange={(e) => setF({ ...f, enabled: e.target.checked })} /> Enabled</label>
      </div>
      <h3>With which models</h3>
      <div className="row" style={{ gap: 18 }}>
        <label className="check"><input type="radio" name="mcp-models" checked={!f.someModels} onChange={() => setF({ ...f, someModels: false })} /> Every model</label>
        <label className="check"><input type="radio" name="mcp-models" checked={f.someModels} onChange={() => setF({ ...f, someModels: true })} /> Only these</label>
      </div>
      {f.someModels && (
        <div style={{ maxHeight: 220, overflowY: 'auto', marginBottom: 12 }}>
          {models.map((m) => (
            <label key={m.id} className="check" style={{ marginBottom: 6 }}>
              <input
                type="checkbox"
                checked={f.modelIds.has(m.id)}
                onChange={(e) => {
                  const s = new Set(f.modelIds)
                  if (e.target.checked) s.add(m.id)
                  else s.delete(m.id)
                  setF({ ...f, modelIds: s })
                }}
              />
              <span>
                {m.displayName} <span className="faint">{m.providerName}</span> {!m.enabled && <span className="badge danger">off</span>}
              </span>
            </label>
          ))}
          {models.length === 0 && <span className="faint">No models yet.</span>}
        </div>
      )}
      <div className="hint" style={{ marginTop: -6, marginBottom: 12 }}>With other models, its tools aren't offered at all, even when MCP is on in the chat.</div>
      <h3>Who may use it</h3>
      <AccessPicker
        name="mcp-access"
        access={f.access}
        options={[['all', 'Everyone'], ['groups', 'Only these groups']]}
        groupIds={f.groupIds}
        groups={groups}
        onChange={(access, groupIds) => setF({ ...f, access, groupIds })}
      />
      <ErrorText error={save.error ?? remove.error} />
      <div className="actions">
        {c && <button className="btn danger" style={{ marginRight: 'auto' }} onClick={() => confirm(`Remove ${c.name}?`) && remove.mutate()}>Remove</button>}
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={!ready || save.isPending} onClick={() => save.mutate()}>Save</button>
      </div>
    </Dialog>
  )
}
