import { useEffect, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { BookOpen, Wrench } from 'lucide-react'
import { useSearchParams } from 'react-router-dom'
import { ago, api, type ConnectorInfo, type McpServerInfo } from '../api'
import { Dialog, ErrorText } from '../ui'

/** Settings → Connections: connect your own account of each knowledge source. */
export function Connections() {
  const qc = useQueryClient()
  const list = useQuery({ queryKey: ['connectors'], queryFn: () => api.get<ConnectorInfo[]>('/connectors') })
  const [connecting, setConnecting] = useState<ConnectorInfo | null>(null)
  const disconnect = useMutation({ mutationFn: (id: string) => api.del(`/connectors/${id}/token`), onSuccess: () => qc.invalidateQueries({ queryKey: ['connectors'] }) })
  if (!list.data?.length) return null
  return (
    <>
      <h2>Knowledge sources</h2>
      <p className="muted" style={{ marginTop: 0 }}>Connect your account so models can search these sources while answering you. They search with your permissions: only what you could open yourself.</p>
      <div className="table-wrap">
        <table className="data">
          <tbody>
            {list.data.map((c) => (
              <tr key={c.id}>
                <td>
                  <BookOpen size={14} style={{ verticalAlign: -2, marginRight: 6 }} />
                  <strong>{c.name}</strong> <span className="faint">{c.baseUrl}</span>
                  {c.description && <div className="faint" style={{ fontSize: 12.5 }}>{c.description}</div>}
                </td>
                <td>{c.connected ? <span className="badge accent">connected {c.tokenHint}</span> : <span className="badge">not connected</span>}</td>
                <td className="faint">{c.connected && `used ${ago(c.lastUsedAt)}`}</td>
                <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                  <button className="btn small" onClick={() => setConnecting(c)}>{c.connected ? 'Replace token' : 'Connect'}</button>{' '}
                  {c.connected && <button className="btn small ghost" onClick={() => disconnect.mutate(c.id)}>Disconnect</button>}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {connecting && <ConnectDialog c={connecting} onClose={() => setConnecting(null)} />}
    </>
  )
}

function ConnectDialog({ c, onClose }: { c: ConnectorInfo; onClose: () => void }) {
  const qc = useQueryClient()
  const [token, setToken] = useState('')
  const connect = useMutation({
    mutationFn: () => api.put<{ remoteUser: string }>(`/connectors/${c.id}/token`, { token }),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['connectors'] })
      onClose()
    },
  })
  return (
    <Dialog title={`Connect ${c.name}`} onClose={onClose}>
      <ol style={{ paddingLeft: 20, marginTop: 0 }}>
        <li>
          Open <a href={`${c.baseUrl}/settings`} target="_blank" rel="noopener noreferrer">{c.name} → Settings → API tokens</a>.
        </li>
        <li>Create a token with <strong>read-only</strong> access (e.g. named “Agora”).</li>
        <li>Paste it here.</li>
      </ol>
      <label className="field">
        <span>Token</span>
        <input className="input mono" value={token} onChange={(e) => setToken(e.target.value)} placeholder="wct_…" autoFocus autoComplete="off" />
        <div className="hint">Stored encrypted. Agora uses it only to search while answering you; each search is logged.</div>
      </label>
      <ErrorText error={connect.error} />
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={!token.trim() || connect.isPending} onClick={() => connect.mutate()}>{connect.isPending ? 'Checking…' : 'Connect'}</button>
      </div>
    </Dialog>
  )
}

/** Settings → Tools of your services: MCP servers each person signs in to with an account of their own. */
export function McpConnections() {
  const qc = useQueryClient()
  const list = useQuery({ queryKey: ['mcp-servers'], queryFn: () => api.get<McpServerInfo[]>('/mcp-servers') })
  const [params, setParams] = useSearchParams()
  // how a sign-in that left the page went (the server sends the person back here)
  const [back] = useState(() => ({ connected: params.get('mcpConnected'), error: params.get('mcpError') }))
  useEffect(() => {
    if (!params.has('mcpConnected') && !params.has('mcpError')) return
    const next = new URLSearchParams(params)
    next.delete('mcpConnected')
    next.delete('mcpError')
    setParams(next, { replace: true })
    document.getElementById('tools')?.scrollIntoView()
  }, [params, setParams])
  const [tokenFor, setTokenFor] = useState<McpServerInfo | null>(null)
  const done = () => qc.invalidateQueries({ queryKey: ['mcp-servers'] })
  const disconnect = useMutation({ mutationFn: (id: string) => api.del(`/mcp-servers/${id}/connection`), onSuccess: done })
  const signIn = useMutation({
    mutationFn: (id: string) => api.post<{ url: string }>(`/mcp-servers/${id}/oauth`, {}),
    onSuccess: (r) => {
      window.location.href = r.url
    },
  })
  const personal = (list.data ?? []).filter((s) => s.auth !== 'server')
  if (!personal.length) return null
  return (
    <>
      <h2 id="tools">Tools of your services</h2>
      <p className="muted" style={{ marginTop: 0 }}>
        Connect your own account so models can use these services' tools in your chats. They act with your permissions there; every call is recorded.
      </p>
      {back.connected && <p className="badge accent" style={{ display: 'inline-block', marginBottom: 10 }}>{back.connected} is connected.</p>}
      {back.error && <p className="error-text">{back.error}</p>}
      <ErrorText error={signIn.error ?? disconnect.error} />
      <div className="table-wrap">
        <table className="data">
          <tbody>
            {personal.map((s) => (
              <tr key={s.id}>
                <td>
                  <Wrench size={14} style={{ verticalAlign: -2, marginRight: 6 }} />
                  <strong>{s.name}</strong> <span className="faint">{s.url}</span>
                  {s.description && <div className="faint" style={{ fontSize: 12.5 }}>{s.description}</div>}
                </td>
                <td>
                  {s.connected ? <span className="badge accent">connected{s.auth === 'token' && s.hint ? ` ${s.hint}` : ''}</span> : <span className="badge">not connected</span>}
                </td>
                <td className="faint">{s.connected && s.connectedAt && `since ${ago(s.connectedAt)}`}</td>
                <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                  {s.auth === 'oauth' ? (
                    <button className="btn small" disabled={signIn.isPending} onClick={() => signIn.mutate(s.id)}>
                      {signIn.isPending && signIn.variables === s.id ? 'Opening…' : s.connected ? 'Sign in again' : 'Sign in'}
                    </button>
                  ) : (
                    <button className="btn small" onClick={() => setTokenFor(s)}>{s.connected ? 'Replace token' : 'Connect'}</button>
                  )}{' '}
                  {s.connected && <button className="btn small ghost" onClick={() => disconnect.mutate(s.id)}>Disconnect</button>}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {tokenFor && <McpTokenDialog s={tokenFor} onClose={() => setTokenFor(null)} />}
    </>
  )
}

function McpTokenDialog({ s, onClose }: { s: McpServerInfo; onClose: () => void }) {
  const qc = useQueryClient()
  const [token, setToken] = useState('')
  const connect = useMutation({
    mutationFn: () => api.put<{ tools: number }>(`/mcp-servers/${s.id}/token`, { token }),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['mcp-servers'] })
      onClose()
    },
  })
  return (
    <Dialog title={`Connect ${s.name}`} onClose={onClose}>
      <p style={{ marginTop: 0 }}>
        Create a token in your {s.name} account
        {s.tokenHelp && (
          <>
            {' '}(<a href={s.tokenHelp} target="_blank" rel="noopener noreferrer">open the page</a>)
          </>
        )}
        , with no more access than models should have on your behalf, and paste it here.
      </p>
      <label className="field">
        <span>Token</span>
        <input className="input mono" type="password" value={token} onChange={(e) => setToken(e.target.value)} autoFocus autoComplete="off" />
        <div className="hint">Checked by connecting with it, then stored encrypted. Used only for tool calls in your chats; each call is recorded.</div>
      </label>
      <ErrorText error={connect.error} />
      <div className="actions">
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={!token.trim() || connect.isPending} onClick={() => connect.mutate()}>{connect.isPending ? 'Checking…' : 'Connect'}</button>
      </div>
    </Dialog>
  )
}
