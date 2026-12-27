import { useEffect, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, type ModelInfo } from '../../api'
import { ErrorText } from '../../ui'
import { ConnectorsAdmin } from './Connectors'

interface OrgSettings {
  name: string
  auditContent: 'full' | 'metadata'
  chatRetentionDays: number | null
  auditRetentionDays: number | null
  defaultMonthlyBudgetUsd: number | null
  rateLimitPerMinute: number | null
  maxRunningAnswers: number | null
  defaultModelId: string | null
  titleModelId: string | null
  systemPrompt: string | null
  notice: string | null
  allowUserSystemPrompt: boolean
  personalConnectors: boolean
  webSearch: {
    engine: 'none' | 'searxng' | 'brave' | 'serper' | 'tavily'
    url: string | null
    apiKeySet: boolean
    apiKey?: string
    maxResults: number
    fetchEnabled: boolean
    claudeNative: boolean
    blockedDomains: string[]
    maxToolCalls: number
  }
  speech: {
    input: 'off' | 'browser' | 'provider'
    inputProviderId: string | null
    inputModel: string
    inputPricePerMinute: number
    output: 'off' | 'browser' | 'provider'
    outputProviderId: string | null
    outputModel: string
    voices: string[]
    outputPricePerMillionChars: number
  }
  /** sub-agents: work a model hands to another instance (absent on a server that doesn't know them) */
  agents?: AgentSettings
  authProviders: { id: string; name: string; type: string }[]
}

interface AgentType {
  name: string
  description: string
  prompt: string
  modelId: string | null
  readOnly: boolean
}

interface AgentSettings {
  enabled: boolean
  maxToolCalls: number
  maxRunning: number
  maxDepth: number
  /** the model that starts a sub-agent chooses its model and effort */
  chooseModel: boolean
  types: AgentType[]
}

const NO_AGENTS: AgentSettings = { enabled: true, maxToolCalls: 30, maxRunning: 4, maxDepth: 1, chooseModel: true, types: [] }

interface ProviderRow {
  id: string
  name: string
  kind: string
  enabled: boolean
}

export function SettingsAdmin() {
  const qc = useQueryClient()
  const loaded = useQuery({ queryKey: ['admin-settings'], queryFn: () => api.get<OrgSettings>('/admin/settings') })
  const models = useQuery({ queryKey: ['models'], queryFn: () => api.get<ModelInfo[]>('/models') })
  const [s, setS] = useState<OrgSettings | null>(null)
  const providers = useQuery({ queryKey: ['admin-providers'], queryFn: () => api.get<ProviderRow[]>('/admin/providers') })
  const speechProviders = (providers.data ?? []).filter((p) => p.kind === 'openai')
  const [blocked, setBlocked] = useState('')
  const [voices, setVoices] = useState('')
  const [saved, setSaved] = useState(false)
  useEffect(() => {
    if (loaded.data && !s) {
      setS(loaded.data)
      setBlocked(loaded.data.webSearch.blockedDomains.join('\n'))
      setVoices(loaded.data.speech.voices.join(', '))
    }
  }, [loaded.data, s])
  const save = useMutation({
    mutationFn: () => {
      const { authProviders: _, ...rest } = s!
      return api.put<OrgSettings>('/admin/settings', {
        ...rest,
        // (types without a name are rows that were added and left empty)
        agents: rest.agents && { ...rest.agents, types: rest.agents.types.map((t) => ({ ...t, name: t.name.trim() })).filter((t) => t.name) },
        webSearch: { ...rest.webSearch, blockedDomains: blocked.split(/[\s,]+/).filter(Boolean) },
        speech: { ...rest.speech, voices: voices.split(/[\n,]+/).map((v) => v.trim()).filter(Boolean) },
      })
    },
    onSuccess: (r) => {
      setS({ ...s!, ...r, authProviders: s!.authProviders, webSearch: { ...r.webSearch, apiKey: undefined } })
      setVoices(r.speech.voices.join(', '))
      setSaved(true)
      setTimeout(() => setSaved(false), 2500)
      qc.invalidateQueries({ queryKey: ['me'] })
      qc.invalidateQueries({ queryKey: ['models'] })
    },
  })
  if (!s) return null
  const ws = s.webSearch
  const setWs = (p: Partial<OrgSettings['webSearch']>) => setS({ ...s, webSearch: { ...ws, ...p } })
  const numOrNull = (v: string) => (v.trim() === '' ? null : Number(v))
  const ag = s.agents ?? NO_AGENTS
  const setAg = (p: Partial<AgentSettings>) => setS({ ...s, agents: { ...ag, ...p } })
  const setType = (i: number, p: Partial<AgentType>) => setAg({ types: ag.types.map((t, n) => (n === i ? { ...t, ...p } : t)) })
  const count = (v: string, min: number, max: number, or: number) => (Number.isFinite(parseInt(v, 10)) ? Math.min(max, Math.max(min, parseInt(v, 10))) : or)
  const sp = s.speech
  const setSp = (p: Partial<OrgSettings['speech']>) => setS({ ...s, speech: { ...sp, ...p } })
  const providerSelect = (value: string | null, onChange: (id: string | null) => void) => (
    <select className="input" value={value ?? ''} onChange={(e) => onChange(e.target.value || null)}>
      <option value="">Choose…</option>
      {speechProviders.map((p) => <option key={p.id} value={p.id}>{p.name}{p.enabled ? '' : ' (off)'}</option>)}
    </select>
  )
  return (
    <div style={{ maxWidth: 760 }}>
      <h2 style={{ marginTop: 0 }}>General</h2>
      <label className="field">
        <span>Organization name</span>
        <input className="input" value={s.name} onChange={(e) => setS({ ...s, name: e.target.value })} />
      </label>
      <div className="two-col">
        <label className="field">
          <span>Default model for new chats</span>
          <select className="input" value={s.defaultModelId ?? ''} onChange={(e) => setS({ ...s, defaultModelId: e.target.value || null })}>
            <option value="">the first one</option>
            {models.data?.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
          </select>
        </label>
        <label className="field">
          <span>Model that names chats</span>
          <select className="input" value={s.titleModelId ?? ''} onChange={(e) => setS({ ...s, titleModelId: e.target.value || null })}>
            <option value="">the chat's own model</option>
            {models.data?.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
          </select>
          <div className="hint">A small, cheap or local model is enough.</div>
        </label>
      </div>
      <label className="field">
        <span>Instructions for every conversation</span>
        <textarea className="input" rows={4} value={s.systemPrompt ?? ''} onChange={(e) => setS({ ...s, systemPrompt: e.target.value || null })} placeholder="e.g. You are the assistant of Acme Corp. Never ask for passwords. Answer in the language of the question." />
      </label>
      <label className="field">
        <span>Notice under the message box</span>
        <input className="input" value={s.notice ?? ''} onChange={(e) => setS({ ...s, notice: e.target.value || null })} placeholder="Conversations are logged. Don't paste customer data into external models." />
      </label>
      <label className="check">
        <input type="checkbox" checked={s.allowUserSystemPrompt} onChange={(e) => setS({ ...s, allowUserSystemPrompt: e.target.checked })} />
        People may add their own instructions per chat
      </label>
      <label className="check">
        <input type="checkbox" checked={s.personalConnectors} onChange={(e) => setS({ ...s, personalConnectors: e.target.checked })} />
        <span>
          People may connect things of their own under Connectors: their mailbox (models read it in their chats, and write as far as the person allows) and HTTP listeners (what arrives is handed to a chat of theirs)
        </span>
      </label>

      <h2>Budgets & limits</h2>
      <div className="two-col">
        <label className="field">
          <span>Default monthly budget per person (USD)</span>
          <input className="input" inputMode="decimal" value={s.defaultMonthlyBudgetUsd ?? ''} onChange={(e) => setS({ ...s, defaultMonthlyBudgetUsd: numOrNull(e.target.value) })} placeholder="unlimited" />
          <div className="hint">Groups and people can have their own.</div>
        </label>
        <label className="field">
          <span>Requests per person per minute</span>
          <input className="input" inputMode="numeric" value={s.rateLimitPerMinute ?? ''} onChange={(e) => setS({ ...s, rateLimitPerMinute: numOrNull(e.target.value) })} placeholder="unlimited" />
        </label>
        <label className="field">
          <span>Answers written at once, on the whole server</span>
          <input className="input" inputMode="numeric" value={s.maxRunningAnswers ?? ''} onChange={(e) => setS({ ...s, maxRunningAnswers: numOrNull(e.target.value) })} placeholder="unlimited" />
          <div className="hint">Counts every chat being answered, sub-agents and schedules included. One more waits in line and starts when another ends; the chat shows that it waits.</div>
        </label>
      </div>

      <h2>Web search</h2>
      <label className="field">
        <span>Search engine</span>
        <select className="input" value={ws.engine} onChange={(e) => setWs({ engine: e.target.value as OrgSettings['webSearch']['engine'] })}>
          <option value="none">None</option>
          <option value="searxng">SearXNG (self-hosted)</option>
          <option value="brave">Brave Search API</option>
          <option value="serper">Serper (Google results, serper.dev)</option>
          <option value="tavily">Tavily</option>
        </select>
      </label>
      {ws.engine === 'searxng' && (
        <label className="field">
          <span>SearXNG URL</span>
          <input className="input" value={ws.url ?? ''} onChange={(e) => setWs({ url: e.target.value || null })} placeholder="http://searxng:8080" />
          <div className="hint">Enable the <code>json</code> format in SearXNG's settings.yml.</div>
        </label>
      )}
      {(ws.engine === 'brave' || ws.engine === 'serper' || ws.engine === 'tavily') && (
        <label className="field">
          <span>API key</span>
          <input className="input" type="password" value={ws.apiKey ?? ''} onChange={(e) => setWs({ apiKey: e.target.value })} placeholder={ws.apiKeySet ? 'unchanged (set)' : ''} autoComplete="off" />
        </label>
      )}
      <label className="check">
        <input type="checkbox" checked={ws.claudeNative} onChange={(e) => setWs({ claudeNative: e.target.checked })} />
        <span>Claude models use Anthropic's own web search (billed by Anthropic, $10 per 1,000 searches; queries and result URLs are still logged)</span>
      </label>
      <label className="check">
        <input type="checkbox" checked={ws.fetchEnabled} onChange={(e) => setWs({ fetchEnabled: e.target.checked })} />
        Models may open web pages (private network addresses are always refused)
      </label>
      <div className="two-col">
        <label className="field">
          <span>Results per search</span>
          <input className="input" inputMode="numeric" value={ws.maxResults} onChange={(e) => setWs({ maxResults: Number(e.target.value) || 1 })} />
        </label>
        <label className="field">
          <span>Searches and page reads per answer</span>
          <input className="input" inputMode="numeric" value={ws.maxToolCalls} onChange={(e) => setWs({ maxToolCalls: Number(e.target.value) || 1 })} />
        </label>
      </div>
      <label className="field">
        <span>Blocked domains</span>
        <textarea className="input mono" rows={3} value={blocked} onChange={(e) => setBlocked(e.target.value)} placeholder={'one per line, subdomains included\nexample.com'} />
      </label>

      <h2>Sub-agents</h2>
      <label className="field">
        <span>Sub-agents</span>
        <select className="input" value={ag.enabled ? 'on' : 'off'} onChange={(e) => setAg({ enabled: e.target.value === 'on' })}>
          <option value="on">Models may hand parts of the work to sub-agents</option>
          <option value="off">Off</option>
        </select>
        <div className="hint">
          A sub-agent starts with an empty context and reports back when it is done. It works in a chat of its own, which the person can open, read and write
          into; it can also run in the background and report later. For a quick lookup a model can use one that runs inside the answer instead. Everything a
          sub-agent does counts towards the person's budget.
        </div>
      </label>
      {ag.enabled && (
        <>
          <div className="two-col">
            <label className="field">
              <span>Sub-agents running at once, per person</span>
              <input className="input" inputMode="numeric" value={ag.maxRunning} onChange={(e) => setAg({ maxRunning: count(e.target.value, 1, 50, 4) })} />
            </label>
            <label className="field">
              <span>Tool calls of a sub-agent inside an answer</span>
              <input className="input" inputMode="numeric" value={ag.maxToolCalls} onChange={(e) => setAg({ maxToolCalls: count(e.target.value, 1, 200, 30) })} />
              <div className="hint">One with a chat of its own has the limits of any answer.</div>
            </label>
          </div>
          <label className="field">
            <span>Levels</span>
            <select className="input" value={ag.maxDepth} onChange={(e) => setAg({ maxDepth: Number(e.target.value) })}>
              <option value={0}>Only sub-agents inside an answer (none with a chat of its own)</option>
              <option value={1}>A chat starts sub-agents; they start none</option>
              <option value={2}>Sub-agents may start sub-agents of their own (2 levels)</option>
              <option value={3}>3 levels</option>
            </select>
          </label>
          <label className="field">
            <span>Model and effort</span>
            <select className="input" value={ag.chooseModel ? 'on' : 'off'} onChange={(e) => setAg({ chooseModel: e.target.value === 'on' })}>
              <option value="on">The model that starts a sub-agent may choose them for the task</option>
              <option value="off">The chat's, or those of the kind of sub-agent</option>
            </select>
            <div className="hint">
              It chooses among the models the person may use, by their prices and descriptions: a cheaper one for searching, say. The task then goes to that
              model's provider, also when the chat runs on a local model.
            </div>
          </label>
          <div className="field">
            <span>Kinds of sub-agents</span>
            <div className="hint" style={{ marginBottom: 8 }}>
              Without any, a sub-agent has the chat's tools and, unless another was chosen for the task, its model. A kind gives it instructions of its own, another model (a cheaper one for
              searching, say) or only the tools that read. The model chooses a kind by its name and description.
            </div>
            {ag.types.map((t, i) => (
              <div key={i} className="card" style={{ padding: 12, marginBottom: 10 }}>
                <div className="two-col">
                  <label className="field">
                    <span>Name</span>
                    <input className="input" value={t.name} onChange={(e) => setType(i, { name: e.target.value })} placeholder="explore" />
                  </label>
                  <label className="field">
                    <span>Model</span>
                    <select className="input" value={t.modelId ?? ''} onChange={(e) => setType(i, { modelId: e.target.value || null })}>
                      <option value="">The chat's model</option>
                      {models.data?.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
                    </select>
                  </label>
                </div>
                <label className="field">
                  <span>What it is for (the model reads this to choose)</span>
                  <input className="input" value={t.description} onChange={(e) => setType(i, { description: e.target.value })} placeholder="Searches the code and reports where things are; changes nothing" />
                </label>
                <label className="field">
                  <span>Instructions for the sub-agent</span>
                  <textarea className="input" rows={3} value={t.prompt} onChange={(e) => setType(i, { prompt: e.target.value })} />
                </label>
                <div className="row" style={{ justifyContent: 'space-between' }}>
                  <label className="check" style={{ margin: 0 }}>
                    <input type="checkbox" checked={t.readOnly} onChange={(e) => setType(i, { readOnly: e.target.checked })} />
                    <span>Only tools that read (no commands, no changes to files, nothing sent)</span>
                  </label>
                  <button className="btn" onClick={() => setAg({ types: ag.types.filter((_, n) => n !== i) })}>Remove</button>
                </div>
              </div>
            ))}
            <button className="btn" onClick={() => setAg({ types: [...ag.types, { name: '', description: '', prompt: '', modelId: null, readOnly: false }] })}>Add a kind</button>
          </div>
        </>
      )}

      <h2>Speech</h2>
      <label className="field">
        <span>Dictation (the microphone in the message box)</span>
        <select className="input" value={sp.input} onChange={(e) => setSp({ input: e.target.value as 'off' })}>
          <option value="off">Off</option>
          <option value="browser">The browser's speech recognition</option>
          <option value="provider">A speech service (through this server)</option>
        </select>
        {sp.input === 'browser' && (
          <div className="hint">No setup and no cost, but Chrome, Edge and Safari send the audio to Google, Microsoft or Apple, and Agora records nothing of it. Firefox can't do it.</div>
        )}
        {sp.input === 'provider' && <div className="hint">The recording goes to the provider you choose. It counts toward budgets and is recorded in the audit log.</div>}
      </label>
      {sp.input === 'provider' && (
        <div className="two-col">
          <label className="field">
            <span>Provider</span>
            {providerSelect(sp.inputProviderId, (id) => setSp({ inputProviderId: id }))}
            <div className="hint">An OpenAI-compatible one with <code>/audio/transcriptions</code>: OpenAI, or a Whisper server of your own (Speaches, LocalAI, vLLM).</div>
          </label>
          <label className="field">
            <span>Speech-to-text model</span>
            <input className="input mono" value={sp.inputModel} onChange={(e) => setSp({ inputModel: e.target.value })} placeholder="whisper-1" />
          </label>
          <label className="field">
            <span>Price per minute of audio (USD)</span>
            <input className="input" inputMode="decimal" value={sp.inputPricePerMinute} onChange={(e) => setSp({ inputPricePerMinute: Number(e.target.value) || 0 })} />
            <div className="hint">OpenAI's whisper-1: 0.006. Your own server: 0.</div>
          </label>
        </div>
      )}
      <label className="field">
        <span>Reading answers aloud</span>
        <select className="input" value={sp.output} onChange={(e) => setSp({ output: e.target.value as 'off' })}>
          <option value="off">Off</option>
          <option value="browser">The voices of each person's computer</option>
          <option value="provider">A speech service (through this server)</option>
        </select>
        {sp.output === 'browser' && <div className="hint">No setup and no cost, and nothing leaves the person's computer. The voices are the system's: plainer than a speech service's.</div>}
        {sp.output === 'provider' && <div className="hint">The text of the answer goes to the provider you choose. It counts toward budgets and is recorded in the audit log.</div>}
      </label>
      {sp.output === 'provider' && (
        <div className="two-col">
          <label className="field">
            <span>Provider</span>
            {providerSelect(sp.outputProviderId, (id) => setSp({ outputProviderId: id }))}
            <div className="hint">An OpenAI-compatible one with <code>/audio/speech</code>: OpenAI, or your own (Speaches, Kokoro-FastAPI, LocalAI).</div>
          </label>
          <label className="field">
            <span>Text-to-speech model</span>
            <input className="input mono" value={sp.outputModel} onChange={(e) => setSp({ outputModel: e.target.value })} placeholder="tts-1" />
          </label>
          <label className="field">
            <span>Voices people can choose</span>
            <input className="input mono" value={voices} onChange={(e) => setVoices(e.target.value)} placeholder="alloy, nova, onyx" />
            <div className="hint">Separated by commas, as the service names them. The first is the one people start with.</div>
          </label>
          <label className="field">
            <span>Price per million characters (USD)</span>
            <input className="input" inputMode="decimal" value={sp.outputPricePerMillionChars} onChange={(e) => setSp({ outputPricePerMillionChars: Number(e.target.value) || 0 })} />
            <div className="hint">OpenAI's tts-1: 15. Your own server: 0.</div>
          </label>
        </div>
      )}
      {(sp.input === 'provider' || sp.output === 'provider') && speechProviders.length === 0 && providers.isSuccess && (
        <div className="banner">No OpenAI-compatible provider is connected yet. Connect the speech service under Models → Connect a provider; it needs no chat models.</div>
      )}

      <ConnectorsAdmin />

      <h2>Audit & retention</h2>
      <label className="field">
        <span>What the audit log keeps of prompts and answers</span>
        <select className="input" value={s.auditContent} onChange={(e) => setS({ ...s, auditContent: e.target.value as 'full' })}>
          <option value="full">The full text</option>
          <option value="metadata">Metadata only (model, size, tokens, cost)</option>
        </select>
        <div className="hint">Check this against your works council / privacy rules. Searches, page reads, sign-ins and admin changes are always logged.</div>
      </label>
      <div className="two-col">
        <label className="field">
          <span>Keep deleted chats for (days)</span>
          <input className="input" inputMode="numeric" value={s.chatRetentionDays ?? ''} onChange={(e) => setS({ ...s, chatRetentionDays: numOrNull(e.target.value) })} placeholder="forever" />
          <div className="hint">Deleted chats stay visible to auditors until then.</div>
        </label>
        <label className="field">
          <span>Keep audit events for (days)</span>
          <input className="input" inputMode="numeric" value={s.auditRetentionDays ?? ''} onChange={(e) => setS({ ...s, auditRetentionDays: numOrNull(e.target.value) })} placeholder="forever" />
        </label>
      </div>

      <h2>Sign-in</h2>
      {s.authProviders.length === 0 ? (
        <p className="muted">Only local passwords. Single sign-on (OIDC: Entra ID, Google, Okta, Keycloak…; GitHub; LDAP / Active Directory; SAML) is configured with <code>AGORA_AUTH_PROVIDERS</code>, see the README.</p>
      ) : (
        <ul>{s.authProviders.map((p) => <li key={p.id}>{p.name} <span className="badge">{p.type}</span></li>)}</ul>
      )}

      <ErrorText error={save.error} />
      <div className="row" style={{ position: 'sticky', bottom: 0, background: 'var(--bg)', padding: '12px 0', borderTop: '1px solid var(--border)', marginTop: 20 }}>
        <button className="btn primary" disabled={save.isPending} onClick={() => save.mutate()}>Save settings</button>
        {saved && <span className="muted">Saved.</span>}
      </div>
    </div>
  )
}
