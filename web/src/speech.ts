// Speech: dictating a message and having answers read aloud. Each is done by the browser itself
// or by the organization's speech service (through the server), as the administrators chose.

import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { ApiError } from './api'

export type SpeechMode = 'off' | 'browser' | 'provider'

// ---- what the person chose (kept in this browser) ----

export interface SpeechPrefs {
  /** voice of the speech service */
  voice: string | null
  /** voice of this computer (its name) */
  browserVoice: string | null
  /** language spoken and read (`de-CH`); null: the browser's for its own speech, detected by a speech service */
  language: string | null
  /** read every answer once it is finished */
  autoRead: boolean
  /** send what was dictated right away */
  autoSend: boolean
}

const DEFAULTS: SpeechPrefs = { voice: null, browserVoice: null, language: null, autoRead: false, autoSend: false }

export function getSpeechPrefs(): SpeechPrefs {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem('agora-speech') ?? '{}') }
  } catch {
    return DEFAULTS
  }
}

export function setSpeechPrefs(p: Partial<SpeechPrefs>): SpeechPrefs {
  const next = { ...getSpeechPrefs(), ...p }
  try {
    localStorage.setItem('agora-speech', JSON.stringify(next))
  } catch {
    /* private mode */
  }
  return next
}

export const LANGUAGES: [string, string][] = [
  ['de-DE', 'Deutsch'],
  ['de-CH', 'Deutsch (Schweiz)'],
  ['de-AT', 'Deutsch (Österreich)'],
  ['en-US', 'English (US)'],
  ['en-GB', 'English (UK)'],
  ['fr-FR', 'Français'],
  ['it-IT', 'Italiano'],
  ['es-ES', 'Español'],
  ['pt-PT', 'Português'],
  ['nl-NL', 'Nederlands'],
  ['pl-PL', 'Polski'],
]

// ---- text worth reading ----

/** An answer as it should be spoken: without code blocks, markup and addresses. */
export function speakable(markdown: string): string {
  return markdown
    .replace(/```[\s\S]*?(```|$)/g, '\n')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/https?:\/\/([^\s/)]+)\S*/g, '$1')
    .replace(/`([^`\n]+)`/g, '$1')
    // table rules, then cells as phrases
    .replace(/^\s*\|?\s*:?-{2,}[\s:|-]*$/gm, '')
    .replace(/^\s*\|(.*)\|\s*$/gm, (_, row: string) => `${row.split('|').map((c) => c.trim()).filter(Boolean).join(', ')}.`)
    // headings and list items end like sentences, so the voice pauses
    .replace(/^\s{0,3}#{1,6}\s+(.*?)\s*$/gm, (_, t: string) => (/[.!?:…]$/.test(t) ? t : `${t}.`))
    .replace(/^\s*(?:[-*+]|\d+[.)])\s+(.*?)\s*$/gm, (_, t: string) => (/[.!?:;,…]$/.test(t) ? t : `${t}.`))
    .replace(/^\s{0,3}>\s?/gm, '')
    .replace(/^\s*([-*_])\s*(\1\s*){2,}$/gm, '')
    .replace(/(\*\*|__|~~)(?=\S)([\s\S]*?\S)\1/g, '$2')
    .replace(/\*(?=\S)([^*\n]*\S)\*/g, '$1')
    .replace(/[ \t]+/g, ' ')
    .replace(/\n{2,}/g, '\n')
    .trim()
}

/** Splits text at sentence ends into pieces a voice gets one at a time (a short first one, so reading starts soon). */
export function pieces(text: string, first = 240, rest = 1200): string[] {
  const out: string[] = []
  let cur = ''
  const limit = () => (out.length === 0 ? first : rest)
  const push = () => {
    if (cur.trim()) out.push(cur.trim())
    cur = ''
  }
  for (const sentence of text.match(/[^.!?…\n]+[.!?…]*["'”’)\]]*\s*|[.!?…\n]+\s*/g) ?? []) {
    let s = sentence
    if (cur && cur.length + s.length > limit()) push()
    // a sentence longer than a piece: cut at spaces
    while (s.length > limit()) {
      let cut = s.lastIndexOf(' ', limit())
      if (cut <= 0) cut = limit()
      out.push(s.slice(0, cut).trim())
      s = s.slice(cut)
    }
    cur += s
  }
  push()
  return out.filter(Boolean)
}

// ---- reading aloud ----

export interface Reading {
  /** what is being read (a message's id) */
  id: string | null
  state: 'idle' | 'loading' | 'playing'
  error: string | null
}

let reading: Reading = { id: null, state: 'idle', error: null }
const listeners = new Set<() => void>()
/** changes whenever reading starts or stops: a loop that sees another number ends */
let run = 0
let halt: (() => void) | null = null

function set(next: Reading) {
  reading = next
  for (const l of listeners) l()
}

export function useReading(): Reading {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l)
      return () => listeners.delete(l)
    },
    () => reading,
  )
}

export function stopReading() {
  run++
  halt?.()
  halt = null
  if ('speechSynthesis' in window) window.speechSynthesis.cancel()
  if (reading.state !== 'idle') set({ id: null, state: 'idle', error: null })
}

/** The voices of this computer (not ones the browser would fetch from a service). */
export function localVoices(): SpeechSynthesisVoice[] {
  if (!('speechSynthesis' in window)) return []
  return window.speechSynthesis.getVoices().filter((v) => v.localService)
}

function browserVoice(prefs: SpeechPrefs): SpeechSynthesisVoice | undefined {
  const voices = localVoices()
  const named = voices.find((v) => v.name === prefs.browserVoice)
  if (named) return named
  const lang = (prefs.language ?? navigator.language).toLowerCase()
  const norm = (v: SpeechSynthesisVoice) => v.lang.replace('_', '-').toLowerCase()
  return (
    voices.find((v) => norm(v) === lang && v.default) ??
    voices.find((v) => norm(v) === lang) ??
    voices.find((v) => norm(v).slice(0, 2) === lang.slice(0, 2)) ??
    voices.find((v) => v.default) ??
    voices[0]
  )
}

function sayInBrowser(text: string, prefs: SpeechPrefs, mine: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const u = new SpeechSynthesisUtterance(text)
    const voice = browserVoice(prefs)
    if (!voice) return reject(new Error('This browser has no voices of its own. Install a voice in your system settings.'))
    u.voice = voice
    u.lang = voice.lang
    u.onstart = () => mine === run && reading.state !== 'playing' && set({ ...reading, state: 'playing' })
    u.onend = () => resolve()
    u.onerror = (e) => (e.error === 'canceled' || e.error === 'interrupted' ? resolve() : reject(new Error(`The browser couldn't read this (${e.error}).`)))
    // Chrome drops utterances nothing refers to
    halt = () => {
      void u
      resolve()
    }
    window.speechSynthesis.speak(u)
  })
}

async function fetchAudio(text: string, voice: string | null, messageId: string | null): Promise<Blob> {
  const res = await fetch('/api/speech/audio', {
    method: 'POST',
    headers: { 'x-agora': '1', 'content-type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify({ text, voice, messageId }),
  })
  if (!res.ok) {
    const data = await res.json().catch(() => undefined)
    throw new ApiError(res.status, data?.error ?? 'error', data?.message ?? res.statusText)
  }
  return res.blob()
}

function playBlob(blob: Blob, mine: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const url = URL.createObjectURL(blob)
    const audio = new Audio(url)
    const done = (e?: Error) => {
      URL.revokeObjectURL(url)
      if (e) reject(e)
      else resolve()
    }
    audio.onended = () => done()
    audio.onerror = () => done(new Error("The audio couldn't be played."))
    halt = () => {
      audio.pause()
      done()
    }
    audio.play().then(
      () => mine === run && reading.state !== 'playing' && set({ ...reading, state: 'playing' }),
      (e) => done(new Error(e?.name === 'NotAllowedError' ? 'The browser blocked the sound: press the speaker under the answer.' : "The audio couldn't be played.")),
    )
  })
}

/** Reads text aloud (markdown as models write it). `id` names what is read; a message's id also goes into the records. */
export async function read(mode: SpeechMode, id: string, markdown: string, messageId: string | null = id) {
  stopReading()
  if (mode === 'off') return
  const parts = pieces(speakable(markdown))
  if (parts.length === 0) return
  const mine = run
  const prefs = getSpeechPrefs()
  set({ id, state: 'loading', error: null })
  try {
    if (mode === 'browser') {
      if (!('speechSynthesis' in window)) throw new Error("This browser can't read aloud.")
      for (const p of parts) {
        if (mine !== run) return
        await sayInBrowser(p, prefs, mine)
      }
    } else {
      // the next piece is fetched while the current one plays
      let next: Promise<Blob> | null = fetchAudio(parts[0]!, prefs.voice, messageId)
      for (let i = 0; next; i++) {
        const blob: Blob = await next
        if (mine !== run) return
        next = i + 1 < parts.length ? fetchAudio(parts[i + 1]!, prefs.voice, messageId) : null
        next?.catch(() => {})
        await playBlob(blob, mine)
        if (mine !== run) return
      }
    }
    if (mine === run) set({ id: null, state: 'idle', error: null })
  } catch (e) {
    if (mine === run) {
      halt = null
      set({ id, state: 'idle', error: e instanceof Error ? e.message : String(e) })
    }
  }
}

// ---- dictation ----

interface Recognition {
  lang: string
  continuous: boolean
  interimResults: boolean
  start(): void
  stop(): void
  abort(): void
  onresult: ((e: { resultIndex: number; results: ArrayLike<ArrayLike<{ transcript: string }> & { isFinal: boolean }> }) => void) | null
  onerror: ((e: { error: string }) => void) | null
  onend: (() => void) | null
}

function recognitionClass(): (new () => Recognition) | undefined {
  const w = window as unknown as { SpeechRecognition?: new () => Recognition; webkitSpeechRecognition?: new () => Recognition }
  return w.SpeechRecognition ?? w.webkitSpeechRecognition
}

/** Why dictation can't work here, or null. */
export function dictationProblem(mode: SpeechMode): string | null {
  if (mode === 'browser') return recognitionClass() ? null : "This browser can't recognize speech (Chrome, Edge and Safari can)."
  if (!navigator.mediaDevices?.getUserMedia) return window.isSecureContext ? "This browser can't record." : 'The microphone needs a secure connection (https).'
  if (typeof MediaRecorder === 'undefined') return "This browser can't record."
  return null
}

const RECORDING_TYPES = ['audio/webm;codecs=opus', 'audio/webm', 'audio/mp4', 'audio/ogg;codecs=opus']
/** a recording ends by itself after this long */
const MAX_SECONDS = 600

const MIC_ERRORS: Record<string, string> = {
  NotAllowedError: 'The microphone is blocked for this site. Allow it in the address bar.',
  'not-allowed': 'The microphone is blocked for this site. Allow it in the address bar.',
  'service-not-allowed': "The browser's speech recognition is turned off.",
  NotFoundError: 'No microphone was found.',
  'audio-capture': 'No microphone was found.',
  network: "The browser's speech recognition can't be reached.",
  'language-not-supported': "The browser's speech recognition doesn't know this language.",
}

async function transcribe(blob: Blob, seconds: number, language: string | null): Promise<string> {
  const q = new URLSearchParams({ seconds: seconds.toFixed(1) })
  if (language) q.set('language', language.slice(0, 2))
  const res = await fetch(`/api/speech/transcriptions?${q}`, {
    method: 'POST',
    headers: { 'x-agora': '1', 'content-type': blob.type || 'audio/webm' },
    credentials: 'same-origin',
    body: blob,
  })
  const data = await res.json().catch(() => undefined)
  if (!res.ok) throw new ApiError(res.status, data?.error ?? 'error', data?.message ?? res.statusText)
  return String(data?.text ?? '')
}

export interface Dictation {
  state: 'idle' | 'recording' | 'working'
  seconds: number
  /** what the browser has understood so far (its own recognition only) */
  heard: string
  error: string | null
  start: () => void
  /** ends the recording; the text goes to `onText` */
  finish: () => void
  /** ends it and throws the recording away */
  cancel: () => void
}

/** Records what the person says and hands the text to `onText`. */
export function useDictation(mode: SpeechMode, onText: (text: string) => void): Dictation {
  const [state, setState] = useState<Dictation['state']>('idle')
  const [seconds, setSeconds] = useState(0)
  const [heard, setHeard] = useState('')
  const [error, setError] = useState<string | null>(null)
  const deliver = useRef(onText)
  deliver.current = onText
  // what ends the session in progress: `keep` says whether its text is wanted
  const end = useRef<((keep: boolean) => void) | null>(null)

  const fail = useCallback((e: unknown) => {
    const key = e instanceof DOMException ? e.name : typeof e === 'string' ? e : ''
    setError(MIC_ERRORS[key] ?? (e instanceof Error ? e.message : `Dictation failed (${String(e)}).`))
    setState('idle')
  }, [])

  const start = useCallback(() => {
    if (end.current || mode === 'off') return
    const problem = dictationProblem(mode)
    if (problem) return setError(problem)
    setError(null)
    setHeard('')
    setSeconds(0)
    stopReading()
    const began = Date.now()
    const clock = window.setInterval(() => {
      const s = (Date.now() - began) / 1000
      setSeconds(s)
      if (s >= MAX_SECONDS) end.current?.(true)
    }, 250)
    const language = getSpeechPrefs().language

    if (mode === 'browser') {
      const rec = new (recognitionClass()!)()
      rec.lang = language ?? navigator.language
      rec.continuous = true
      rec.interimResults = true
      let final = ''
      let keep = true
      let failed = false
      rec.onresult = (e) => {
        let interim = ''
        for (let i = e.resultIndex; i < e.results.length; i++) {
          const r = e.results[i]!
          if (r.isFinal) final += r[0]!.transcript
          else interim += r[0]!.transcript
        }
        setHeard((final + interim).trim())
      }
      rec.onerror = (e) => {
        // silence and our own stop aren't failures
        if (e.error === 'no-speech' || e.error === 'aborted') return
        failed = true
        fail(e.error)
      }
      rec.onend = () => {
        window.clearInterval(clock)
        end.current = null
        setHeard('')
        if (failed) return
        setState('idle')
        if (keep && final.trim()) deliver.current(final.trim())
      }
      end.current = (k) => {
        keep = k
        if (k) rec.stop()
        else rec.abort()
      }
      setState('recording')
      try {
        rec.start()
      } catch (e) {
        window.clearInterval(clock)
        end.current = null
        fail(e)
      }
      return
    }

    // the speech service: record, then send the recording
    let cancelled = false
    end.current = () => {
      cancelled = true
    }
    setState('recording')
    navigator.mediaDevices.getUserMedia({ audio: true }).then(
      (stream) => {
        const release = () => stream.getTracks().forEach((t) => t.stop())
        if (cancelled) {
          release()
          window.clearInterval(clock)
          end.current = null
          return setState('idle')
        }
        const type = RECORDING_TYPES.find((t) => MediaRecorder.isTypeSupported(t))
        const rec = new MediaRecorder(stream, type ? { mimeType: type } : undefined)
        const chunks: Blob[] = []
        let keep = true
        rec.ondataavailable = (e) => e.data.size > 0 && chunks.push(e.data)
        rec.onstop = () => {
          release()
          window.clearInterval(clock)
          end.current = null
          const length = (Date.now() - began) / 1000
          const blob = new Blob(chunks, { type: rec.mimeType || type || 'audio/webm' })
          if (!keep || blob.size === 0) return setState('idle')
          setState('working')
          transcribe(blob, length, language).then((text) => {
            setState('idle')
            if (text.trim()) deliver.current(text.trim())
            else setError('Nothing was understood.')
          }, fail)
        }
        end.current = (k) => {
          keep = k
          if (rec.state !== 'inactive') rec.stop()
        }
        rec.start()
      },
      (e) => {
        window.clearInterval(clock)
        end.current = null
        fail(e)
      },
    )
  }, [mode, fail])

  const finish = useCallback(() => end.current?.(true), [])
  const cancel = useCallback(() => end.current?.(false), [])
  // leaving the page ends a recording
  useEffect(() => () => end.current?.(false), [])
  return { state, seconds, heard, error, start, finish, cancel }
}
