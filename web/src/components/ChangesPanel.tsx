import { useMemo, useState } from 'react'
import { ChevronDown, ChevronRight, FilePen, FilePlus, SquareTerminal, X } from 'lucide-react'
import type { CommandChange, Message, ToolPart } from '../api'

/** One write or edit of a file by the chat's model, or what one of its commands changed in it. */
export interface FileChange {
  id: string
  kind: 'write' | 'edit' | 'command'
  path: string
  /** edit: the text replaced and what replaced it; write: the whole content in `new` */
  old: string
  new: string
  all: boolean
  status: ToolPart['status']
  /** command: the command line and what it changed in this file */
  command?: string
  change?: CommandChange
}

const str = (v: unknown) => (typeof v === 'string' ? v : '')

/** The files written or edited in these messages (the shown branch of the chat), in the order of their first change. */
export function fileChanges(messages: Message[]): Map<string, FileChange[]> {
  const files = new Map<string, FileChange[]>()
  for (const m of messages) {
    for (const p of m.parts ?? []) {
      if (p.type === 'tool' && p.tool === 'run_command' && p.changes?.length) {
        // (whatever became of the command, these changes were found in the folder after it)
        const command = str(p.input?.command)
        for (const change of p.changes) {
          const c: FileChange = { id: `${p.id}:${change.path}`, kind: 'command', path: change.path, old: '', new: '', all: false, status: 'done', command, change }
          const list = files.get(change.path)
          if (list) list.push(c)
          else files.set(change.path, [c])
        }
        continue
      }
      if (p.type !== 'tool' || (p.tool !== 'write_file' && p.tool !== 'edit_file')) continue
      if (p.feature !== 'code' || !p.input) continue
      // declined, blocked or failed calls changed nothing
      if (p.status !== 'done' && p.status !== 'running' && p.status !== 'asking') continue
      const path = str(p.input.path)
      if (!path) continue
      const c: FileChange = p.tool === 'write_file'
        ? { id: p.id, kind: 'write', path, old: '', new: str(p.input.content), all: false, status: p.status }
        : { id: p.id, kind: 'edit', path, old: str(p.input.old), new: str(p.input.new), all: p.input.replaceAll === true, status: p.status }
      const list = files.get(path)
      if (list) list.push(c)
      else files.set(path, [c])
    }
  }
  return files
}

type Line = { t: ' ' | '-' | '+' | '@'; s: string }

const splitLines = (s: string) => (s === '' ? [] : s.replace(/\n$/, '').split('\n'))

/** The lines of a unified diff's hunks (`@`: a hunk's header). */
export function unifiedLines(diff: string): Line[] {
  const out: Line[] = []
  for (const l of splitLines(diff)) {
    if (l.startsWith('@@')) out.push({ t: '@', s: l })
    else if (l.startsWith('+') || l.startsWith('-') || l.startsWith(' ')) out.push({ t: l[0] as Line['t'], s: l.slice(1) })
    // ("\\ No newline at end of file" and the like)
  }
  return out
}

/** A line diff of the replaced text and its replacement (LCS; past a size, all old lines out and all new ones in). */
export function lineDiff(a: string, b: string): Line[] {
  const x = splitLines(a)
  const y = splitLines(b)
  let pre = 0
  while (pre < x.length && pre < y.length && x[pre] === y[pre]) pre++
  let suf = 0
  while (suf < x.length - pre && suf < y.length - pre && x[x.length - 1 - suf] === y[y.length - 1 - suf]) suf++
  const xs = x.slice(pre, x.length - suf)
  const ys = y.slice(pre, y.length - suf)
  const mid: Line[] = []
  if (xs.length * ys.length > 250_000) {
    xs.forEach((s) => mid.push({ t: '-', s }))
    ys.forEach((s) => mid.push({ t: '+', s }))
  } else {
    // lcs[i][j]: length of the longest common subsequence of xs[i..] and ys[j..]
    const n = xs.length
    const m = ys.length
    const lcs = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1))
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) lcs[i][j] = xs[i] === ys[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1])
    let i = 0
    let j = 0
    while (i < n || j < m) {
      if (i < n && j < m && xs[i] === ys[j]) {
        mid.push({ t: ' ', s: xs[i++] })
        j++
      } else if (i < n && (j === m || lcs[i + 1][j] >= lcs[i][j + 1])) mid.push({ t: '-', s: xs[i++] })
      else mid.push({ t: '+', s: ys[j++] })
    }
  }
  return [...x.slice(0, pre).map((s): Line => ({ t: ' ', s })), ...mid, ...x.slice(x.length - suf).map((s): Line => ({ t: ' ', s }))]
}

// the panel renders again with every streamed piece of the answer: line counts are worked out once per change
const counted = new Map<string, [number, number]>()
function counts(c: FileChange): [number, number] {
  if (c.change) return [c.change.add, c.change.del]
  if (c.kind === 'write') return [splitLines(c.new).length, 0]
  const key = `${c.id}:${c.old.length}:${c.new.length}`
  let n = counted.get(key)
  if (!n) {
    const d = lineDiff(c.old, c.new)
    n = [d.filter((l) => l.t === '+').length, d.filter((l) => l.t === '-').length]
    if (counted.size > 2000) counted.clear()
    counted.set(key, n)
  }
  return n
}

const BY_COMMAND = { added: 'Created by a command', modified: 'Changed by a command', deleted: 'Deleted by a command', type: 'Changed in type by a command' }

function Change({ c, n }: { c: FileChange; n: number }) {
  const lines = useMemo<Line[]>(
    () => (c.change ? unifiedLines(c.change.diff) : c.kind === 'write' ? splitLines(c.new).map((s) => ({ t: '+', s })) : lineDiff(c.old, c.new)),
    [c.change, c.kind, c.old, c.new],
  )
  const ch = c.change
  return (
    <div className="change">
      <div className="change-head faint">
        {c.kind === 'command' ? <SquareTerminal size={12} /> : c.kind === 'write' ? <FilePlus size={12} /> : <FilePen size={12} />}
        <span>
          {n}. {ch ? BY_COMMAND[ch.status] ?? BY_COMMAND.modified : c.kind === 'write' ? 'Written whole' : c.all ? 'Edited (every occurrence)' : 'Edited'}
        </span>
        {c.status !== 'done' && <span className="badge warn">{c.status === 'asking' ? 'waiting for you' : 'in progress'}</span>}
      </div>
      {c.command && (
        <div className="change-command mono faint" title={c.command}>
          $ {c.command.length > 200 ? `${c.command.slice(0, 200)}…` : c.command}
        </div>
      )}
      {ch?.binary ? (
        <p className="faint change-note">A binary file: no diff shown.</p>
      ) : (
        lines.length > 0 && (
          <pre className="diff">
            {lines.map((l, i) => (
              <div key={i} className={l.t === '+' ? 'add' : l.t === '-' ? 'del' : l.t === '@' ? 'hunk' : undefined}>
                {l.t !== '@' && <span className="sign">{l.t}</span>}
                {l.s || ' '}
              </div>
            ))}
          </pre>
        )
      )}
      {ch?.truncated && <p className="faint change-note">The diff was longer; the rest is not shown.</p>}
    </div>
  )
}

function FileEntry({ path, changes }: { path: string; changes: FileChange[] }) {
  const [open, setOpen] = useState(true)
  const [add, del] = changes.reduce(([a, d], c) => {
    const [x, y] = counts(c)
    return [a + x, d + y]
  }, [0, 0])
  const slash = path.lastIndexOf('/')
  return (
    <div className="changes-file">
      <button className="changes-file-head" onClick={() => setOpen(!open)} title={path} aria-expanded={open}>
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <span className="changes-path mono">
          {slash >= 0 && <span className="dir faint">{path.slice(0, slash + 1)}</span>}
          <span className="name">{path.slice(slash + 1)}</span>
        </span>
        <span className="grow" />
        <span className="changes-count">
          {add > 0 && <span className="plus">+{add}</span>} {del > 0 && <span className="minus">−{del}</span>}
        </span>
      </button>
      {open && changes.map((c, i) => <Change key={c.id} c={c} n={i + 1} />)}
    </div>
  )
}

/** The side panel listing what the chat changed in files, per file, to review it. */
export function ChangesPanel({ files, onClose }: { files: Map<string, FileChange[]>; onClose: () => void }) {
  const total = [...files.values()].reduce((n, l) => n + l.length, 0)
  return (
    <aside className="changes-panel" aria-label="File changes">
      <div className="changes-top">
        <strong>File changes</strong>
        <span className="faint" style={{ fontSize: 13 }}>
          {files.size} {files.size === 1 ? 'file' : 'files'}, {total} {total === 1 ? 'change' : 'changes'}
        </span>
        <span className="grow" />
        <button className="icon-btn" title="Close" aria-label="Close the file changes" onClick={onClose}>
          <X size={16} />
        </button>
      </div>
      <div className="changes-list">
        {files.size === 0 ? (
          <p className="faint" style={{ fontSize: 13, padding: '0 14px' }}>No file has been written, edited or changed by a command in this chat yet.</p>
        ) : (
          [...files].map(([path, changes]) => <FileEntry key={path} path={path} changes={changes} />)
        )}
      </div>
    </aside>
  )
}
