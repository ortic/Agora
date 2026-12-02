import { memo, useEffect, useState, type ReactNode } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import rehypeHighlight from 'rehype-highlight'
import { Check, Code, Copy, Image as ImageIcon, X } from 'lucide-react'

export type Theme = 'system' | 'light' | 'dark'

export function getTheme(): Theme {
  try {
    return (localStorage.getItem('agora-theme') as Theme) || 'system'
  } catch {
    return 'system'
  }
}

export function applyTheme(t: Theme = getTheme()) {
  const root = document.documentElement
  if (t === 'system') root.removeAttribute('data-theme')
  else root.setAttribute('data-theme', t)
  try {
    localStorage.setItem('agora-theme', t)
  } catch {
    /* private mode */
  }
}

export function CopyButton({ text, label }: { text: string; label?: string }) {
  const [done, setDone] = useState(false)
  return (
    <button
      className="icon-btn"
      title={label ?? 'Copy'}
      aria-label={label ?? 'Copy'}
      onClick={() => {
        navigator.clipboard.writeText(text).then(() => {
          setDone(true)
          setTimeout(() => setDone(false), 1500)
        })
      }}
    >
      {done ? <Check size={15} /> : <Copy size={15} />}
    </button>
  )
}

/** Code blocks shown as the picture they describe. */
const DRAWN = ['svg', 'mermaid']

function CodeBlock({ className, children }: { className?: string; children?: ReactNode }) {
  const lang = /language-([\w-]+)/.exec(className ?? '')?.[1]
  const text = textOf(children)
  const kind = lang === 'svg' || (lang === 'xml' && /^\s*(<\?xml[^>]*>\s*)?<svg[\s>]/.test(text)) ? 'svg' : lang
  const drawable = !!kind && DRAWN.includes(kind)
  const [asCode, setAsCode] = useState(false)
  const [failed, setFailed] = useState(false)
  // (a diagram still being written may fail; the next version is tried again)
  useEffect(() => setFailed(false), [text])
  const picture = drawable && !asCode && !failed
  return (
    <div className="code-block">
      <div className="code-head">
        <span>{lang ?? 'code'}</span>
        <span className="row" style={{ gap: 2 }}>
          {drawable && !failed && (
            <button className="icon-btn" title={asCode ? 'Show the picture' : 'Show the code'} aria-label={asCode ? 'Show the picture' : 'Show the code'} onClick={() => setAsCode(!asCode)}>
              {asCode ? <ImageIcon size={15} /> : <Code size={15} />}
            </button>
          )}
          <CopyButton text={text.replace(/\n$/, '')} label="Copy code" />
        </span>
      </div>
      {picture && kind === 'svg' && <SvgPicture text={text} onFail={() => setFailed(true)} />}
      {picture && kind === 'mermaid' && <MermaidPicture text={text} onFail={() => setFailed(true)} />}
      {!picture && (
        <pre>
          <code className={className}>{children}</code>
        </pre>
      )}
    </div>
  )
}

const svgUrl = (svg: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`

/**
 * The SVG with a size of its own: as an image, an SVG without width and height is drawn 300×150
 * or not at all. They come from its viewBox (at most 720 wide, small drawings scaled up to
 * `minWidth`); Mermaid's `width="100%"` too.
 */
function sized(svg: string, minWidth = 0): string {
  const doc = new DOMParser().parseFromString(svg, 'image/svg+xml')
  const el = doc.documentElement
  if (el.nodeName !== 'svg') return svg
  const box = (el.getAttribute('viewBox') ?? '').split(/[\s,]+/).map(Number)
  const fixed = (a: string) => /^\d+(\.\d+)?(px)?$/.test(el.getAttribute(a) ?? '')
  if (box.length === 4 && box[2] > 0 && box[3] > 0 && !(fixed('width') && fixed('height'))) {
    const w = Math.min(Math.max(box[2], minWidth), 720)
    el.setAttribute('width', String(w))
    el.setAttribute('height', String((w * box[3]) / box[2]))
    el.style.removeProperty('max-width')
  }
  return new XMLSerializer().serializeToString(el)
}

/** An SVG the model wrote. Shown as an image: scripts and links in it don't run, nothing is fetched. */
function SvgPicture({ text, onFail }: { text: string; onFail: () => void }) {
  const done = /<\/svg>\s*$/.test(text.trim())
  // (while it is still being written, the code is shown)
  if (!done) {
    return (
      <pre>
        <code>{text}</code>
      </pre>
    )
  }
  const url = svgUrl(sized(text, 400))
  return (
    <div className="picture light">
      <a href={url} target="_blank" rel="noreferrer" title="Open in a new tab">
        <img src={url} alt="Drawing" onError={onFail} />
      </a>
    </div>
  )
}

let mermaidSeq = 0

function darkTheme() {
  const t = document.documentElement.getAttribute('data-theme')
  return t ? t === 'dark' : window.matchMedia('(prefers-color-scheme: dark)').matches
}

/** A Mermaid diagram: drawn by Mermaid (loaded on first use), shown as an image. */
function MermaidPicture({ text, onFail }: { text: string; onFail: () => void }) {
  const [svg, setSvg] = useState<string | null>(null)
  useEffect(() => {
    let gone = false
    // a diagram still being written fails to parse: it is drawn once it stops changing
    const timer = setTimeout(async () => {
      try {
        const mermaid = (await import('mermaid')).default
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: 'strict',
          theme: darkTheme() ? 'dark' : 'default',
          htmlLabels: false,
          flowchart: { htmlLabels: false },
          suppressErrorRendering: true,
        })
        const out = await mermaid.render(`mermaid-${++mermaidSeq}`, text)
        if (!gone) setSvg(sized(out.svg))
      } catch {
        if (!gone) onFail()
      }
    }, 400)
    return () => {
      gone = true
      clearTimeout(timer)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text])
  if (!svg) return <div className="picture faint" style={{ fontSize: 13 }}>Drawing the diagram…</div>
  return (
    <div className="picture">
      <a href={svgUrl(svg)} target="_blank" rel="noreferrer" title="Open in a new tab">
        <img src={svgUrl(svg)} alt="Diagram" />
      </a>
    </div>
  )
}

function textOf(node: ReactNode): string {
  if (node == null || typeof node === 'boolean') return ''
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(textOf).join('')
  if (typeof node === 'object' && 'props' in node) return textOf((node as { props: { children?: ReactNode } }).props.children)
  return ''
}

const REMARK = [remarkGfm]
const REHYPE: NonNullable<Parameters<typeof ReactMarkdown>[0]['rehypePlugins']> = [[rehypeHighlight, { detect: false, ignoreMissing: true }]]
const MD_COMPONENTS: NonNullable<Parameters<typeof ReactMarkdown>[0]['components']> = {
  pre: ({ children }) => {
    const child = Array.isArray(children) ? children[0] : children
    const props = (child as { props?: { className?: string; children?: ReactNode } })?.props ?? {}
    return <CodeBlock className={props.className}>{props.children}</CodeBlock>
  },
  a: ({ href, children }) => (
    <a href={href} target="_blank" rel="noopener noreferrer">
      {children}
    </a>
  ),
}

/** Markdown as the models write it: GitHub flavour, highlighted code, no raw HTML.
 * Parsed again only when the text changes (a long chat has many of them on the page). */
export const Markdown = memo(function Markdown({ text }: { text: string }) {
  return (
    <div className="md">
      <ReactMarkdown remarkPlugins={REMARK} rehypePlugins={REHYPE} components={MD_COMPONENTS}>
        {text}
      </ReactMarkdown>
    </div>
  )
})

export function Dialog({ title, onClose, children, wide }: { title: string; onClose: () => void; children: ReactNode; wide?: boolean }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])
  return (
    <div className="dialog-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={`dialog${wide ? ' wide' : ''}`} role="dialog" aria-modal="true" aria-label={title}>
        <div className="row" style={{ marginBottom: 12 }}>
          <h2 className="grow" style={{ margin: 0 }}>
            {title}
          </h2>
          <button className="icon-btn" onClick={onClose} aria-label="Close">
            <X size={16} />
          </button>
        </div>
        {children}
      </div>
    </div>
  )
}

export function Avatar({ name }: { name: string }) {
  const initials = name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((p) => p[0]!.toUpperCase())
    .join('')
  return <span className="avatar" aria-hidden="true">{initials || '?'}</span>
}

export function ErrorText({ error }: { error: unknown }) {
  if (!error) return null
  return <div className="banner error" style={{ marginTop: 10 }}>{error instanceof Error ? error.message : String(error)}</div>
}

export function hostOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, '')
  } catch {
    return url
  }
}

/** Bar chart of a series (days). */
export function Bars({ values, labels, format }: { values: number[]; labels: string[]; format: (n: number) => string }) {
  const max = Math.max(...values, 0) || 1
  return (
    <div>
      <div className="bars" role="img" aria-label="Chart by day">
        {values.map((v, i) => (
          <div key={i} className="bar" style={{ height: `${(v / max) * 100}%` }} title={`${labels[i]}: ${format(v)}`} />
        ))}
      </div>
      <div className="bars-axis">
        <span>{labels[0]}</span>
        <span>{labels[labels.length - 1]}</span>
      </div>
    </div>
  )
}

export function Meter({ value, max }: { value: number; max: number | null }) {
  if (!max) return null
  const pct = Math.min(100, (value / max) * 100)
  return (
    <div className={`meter${pct >= 100 ? ' over' : pct >= 80 ? ' warn' : ''}`} role="meter" aria-valuenow={value} aria-valuemax={max}>
      <div style={{ width: `${pct}%` }} />
    </div>
  )
}
