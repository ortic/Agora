import { useEffect, useRef, useState } from 'react'
import { Link, useParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ChevronLeft, RefreshCw } from 'lucide-react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import '@xterm/xterm/css/xterm.css'
import { api, type CloudInfo } from '../api'
import { CopyButton, ErrorText } from '../ui'

type State = 'connecting' | 'open' | 'closed'

/** `/cloud/:id/terminal`: the environment's serial console, where people log in and type commands. */
export default function TerminalPage() {
  const { id } = useParams()
  const qc = useQueryClient()
  const info = useQuery({ queryKey: ['cloud'], queryFn: () => api.get<CloudInfo>('/cloud') })
  const env = info.data?.envs.find((e) => e.id === id)
  const login = useQuery({ queryKey: ['cloud-login', id], queryFn: () => api.get<{ user: string; password: string }>(`/cloud/envs/${id}/login`), enabled: !!env?.manage })
  const renew = useMutation({
    mutationFn: () => api.post<{ user: string; password: string }>(`/cloud/envs/${id}/login`),
    onSuccess: (d) => qc.setQueryData(['cloud-login', id], d),
  })
  const box = useRef<HTMLDivElement>(null)
  const term = useRef<Terminal | null>(null)
  const fit = useRef<FitAddon | null>(null)
  const ws = useRef<WebSocket | null>(null)
  const [state, setState] = useState<State>('connecting')
  const [attempt, setAttempt] = useState(0)
  const [problem, setProblem] = useState<string | null>(null)
  const running = env?.status === 'running'

  useEffect(() => {
    const t = new Terminal({ cursorBlink: true, fontSize: 14, fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace', theme: { background: '#111418' } })
    const f = new FitAddon()
    t.loadAddon(f)
    t.open(box.current!)
    f.fit()
    term.current = t
    fit.current = f
    const onResize = () => f.fit()
    window.addEventListener('resize', onResize)
    const typed = t.onData((d) => ws.current?.readyState === WebSocket.OPEN && ws.current.send(new TextEncoder().encode(d)))
    return () => {
      window.removeEventListener('resize', onResize)
      typed.dispose()
      t.dispose()
    }
  }, [])

  useEffect(() => {
    if (!id || !running) return
    setState('connecting')
    setProblem(null)
    const s = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/cloud/envs/${id}/terminal`)
    s.binaryType = 'arraybuffer'
    ws.current = s
    s.onopen = () => {
      setState('open')
      term.current?.focus()
      // a fresh prompt
      s.send(new TextEncoder().encode('\r'))
    }
    s.onmessage = (e) => term.current?.write(typeof e.data === 'string' ? e.data : new Uint8Array(e.data))
    s.onclose = (e) => {
      setState('closed')
      if (e.code !== 1000 && e.code !== 1005) setProblem("The connection ended. Someone else may have the terminal open (it takes one connection at a time), or the environment stopped.")
    }
    s.onerror = () => setProblem("The terminal can't be reached. If the environment was started before the terminal existed, restart it once on its page.")
    return () => s.close()
  }, [id, running, attempt])

  // the serial line doesn't know the window's size: tell the shell
  const sendSize = () => {
    const t = term.current
    if (!t || ws.current?.readyState !== WebSocket.OPEN) return
    ws.current.send(new TextEncoder().encode(`stty rows ${t.rows} cols ${t.cols}\r`))
    t.focus()
  }

  return (
    <div className="page terminal-page">
      <div className="page-inner" style={{ maxWidth: 1200 }}>
        <div className="row" style={{ gap: 10, alignItems: 'center', flexWrap: 'wrap', marginBottom: 10 }}>
          <Link to="/cloud" className="btn ghost"><ChevronLeft size={15} /> Cloud environment</Link>
          <h1 className="grow" style={{ margin: 0, fontSize: 20 }}>
            Terminal{env?.kind === 'project' && env.projectName ? ` · ${env.projectName}` : ''}
          </h1>
          <span className={`badge ${state === 'open' ? 'accent' : state === 'connecting' ? 'warn' : ''}`}>{state === 'open' ? 'connected' : state === 'connecting' ? (running ? 'connecting' : 'not running') : 'disconnected'}</span>
          {state === 'closed' && running && (
            <button className="btn" onClick={() => setAttempt((n) => n + 1)}><RefreshCw size={14} /> Connect again</button>
          )}
          <button className="btn" disabled={state !== 'open'} onClick={sendSize} title="Run stty with this window's size, after you are logged in (for editors and pagers)">Fit size</button>
        </div>
        {login.data && (
          <div className="row faint" style={{ gap: 8, alignItems: 'center', flexWrap: 'wrap', fontSize: 13, marginBottom: 10 }}>
            <span>Log in as <code>{login.data.user}</code> with the password</span>
            <code>{login.data.password}</code>
            <CopyButton text={login.data.password} />
            <button className="btn small ghost" disabled={renew.isPending} onClick={() => confirm('Make a new password? The old one stops working.') && renew.mutate()}>New password</button>
            <span>· <code>sudo</code> needs no password.</span>
          </div>
        )}
        <ErrorText error={info.error ?? login.error ?? renew.error} />
        {info.data && !env && <div className="banner error">This environment doesn't exist, or it isn't yours to open.</div>}
        {env && !running && <div className="banner">The environment isn't running. <Link to="/cloud">Start it on its page</Link>, then come back.</div>}
        {problem && <div className="banner error" style={{ marginBottom: 10 }}>{problem}</div>}
        <div ref={box} className="terminal-box" onClick={() => term.current?.focus()} />
      </div>
    </div>
  )
}
