import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ago, api, type CloudEnv } from '../../api'
import { ErrorText } from '../../ui'
import { ConsoleDialog, gib, StatusBadge } from '../Cloud'
import { AccessPicker, useGroups, type Group } from './Desktop'

type Access = 'nobody' | 'all' | 'groups'
type Image = { name: string; url: string }

interface Feature {
  access: Access
  config: Record<string, unknown>
  groupIds: string[]
}

const text = (v: unknown, fallback = '') => (v == null ? fallback : String(v))

/** Admin → Cloud: who gets a virtual machine on the server, what it is like, and the ones there are. */
export function CloudAdmin() {
  const desktop = useQuery({ queryKey: ['admin-desktop'], queryFn: () => api.get<{ features: Record<string, Feature> }>('/admin/desktop') })
  const envs = useQuery({
    queryKey: ['admin-cloud'],
    queryFn: () => api.get<{ envs: CloudEnv[]; running: number; maxRunning: number; images: Image[] }>('/admin/cloud'),
    refetchInterval: (q) => (q.state.data?.envs.some((e) => e.status === 'starting' || e.status === 'stopping') ? 2000 : 15_000),
  })
  const groups = useGroups()
  const feature = desktop.data?.features.cloud
  return (
    <>
      <p className="muted" style={{ marginTop: 0 }}>
        A cloud environment is a virtual machine on this server (QEMU, one per person or per shared project) where models work on code like in a dev container on
        the person's computer, but it keeps running when that computer is off. People turn on <b>Server</b> in the message box, in the web app or in Agora Desktop.
        Every call is recorded like the desktop app's.
      </p>
      <ErrorText error={desktop.error ?? envs.error} />
      {feature && envs.data && <FeatureForm feature={feature} groups={groups.data ?? []} images={envs.data.images} />}
      <h2 style={{ marginTop: 24 }}>Environments</h2>
      {envs.data && (
        <p className="muted" style={{ marginTop: 0 }}>
          {envs.data.running} of at most {envs.data.maxRunning} running.
        </p>
      )}
      {envs.data && <RestartAll envs={envs.data.envs} />}
      {envs.data?.envs.length === 0 && <div className="faint">None yet.</div>}
      {!!envs.data?.envs.length && (
        <div className="table-wrap">
          <table className="data">
            <thead>
              <tr>
                <th>Whose</th>
                <th>State</th>
                <th>Size</th>
                <th>Disk used</th>
                <th>Last used</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {envs.data.envs.map((e) => (
                <EnvRow key={e.id} env={e} />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  )
}

/** Running environments with an older size than the settings', restarted in one go. */
function RestartAll({ envs }: { envs: CloudEnv[] }) {
  const qc = useQueryClient()
  const restart = useMutation({
    mutationFn: () => api.post<{ restarted: number }>('/admin/cloud/restart'),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['admin-cloud'] }),
  })
  const n = envs.filter((e) => e.restartToApply).length
  if (!n) return null
  return (
    <div className="banner" style={{ marginBottom: 12 }}>
      {n === 1 ? 'One running environment has' : `${n} running environments have`} an older size than the settings give them; a restart applies it. What runs in them
      (dev servers, background jobs, an answer being written) ends.{' '}
      <button
        className="btn"
        style={{ marginLeft: 6 }}
        disabled={restart.isPending}
        onClick={() => confirm(`Restart ${n === 1 ? 'it' : `these ${n} environments`} now?`) && restart.mutate()}
      >
        Restart {n === 1 ? 'it' : 'them'}
      </button>
      <ErrorText error={restart.error} />
    </div>
  )
}

function EnvRow({ env }: { env: CloudEnv }) {
  const qc = useQueryClient()
  const done = () => qc.invalidateQueries({ queryKey: ['admin-cloud'] })
  const restart = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/restart`), onSuccess: done })
  const stop = useMutation({ mutationFn: () => api.post(`/cloud/envs/${env.id}/stop`), onSuccess: done })
  const del = useMutation({ mutationFn: () => api.del(`/cloud/envs/${env.id}`), onSuccess: done })
  const [showConsole, setConsole] = useState(false)
  const up = env.status === 'running' || env.status === 'starting'
  return (
    <tr>
      <td>
        {env.kind === 'own' ? env.user ?? '(deleted user)' : <>project <b>{env.projectName}</b> <span className="faint">of {env.projectOwner}</span></>}
        {env.keepRunning && <span className="badge accent" style={{ marginLeft: 6 }}>kept running</span>}
        {env.noticeAt && <span className="badge warn" style={{ marginLeft: 6 }} title={env.deleteAt ? `deleted on ${new Date(env.deleteAt).toLocaleDateString()} unless kept` : undefined}>asked whether needed</span>}
      </td>
      <td title={env.detail ?? undefined}>
        <StatusBadge env={env} />
      </td>
      <td className="faint" style={{ whiteSpace: 'nowrap' }}>
        {env.cpus} CPUs · {gib(env.memoryMib * 1024 ** 2)} · {env.diskGib} GiB
        {env.restartToApply && (
          <span className="badge warn" style={{ marginLeft: 6 }} title={`At its next start: ${env.settingsSize.cpus} CPUs · ${gib(env.settingsSize.memoryMib * 1024 ** 2)} · ${env.settingsSize.diskGib} GiB`}>
            restart to apply
          </span>
        )}
      </td>
      <td className="faint">{gib(env.diskUsedBytes)}</td>
      <td className="faint" style={{ whiteSpace: 'nowrap' }}>{ago(env.lastUsedAt)}</td>
      <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
        <button className="btn small ghost" onClick={() => setConsole(true)}>Console</button>
        {env.restartToApply && (
          <button className="btn small ghost" disabled={restart.isPending} onClick={() => confirm('Restart it with the new size? What runs in it ends.') && restart.mutate()}>
            Restart
          </button>
        )}
        {up && <button className="btn small ghost" disabled={stop.isPending} onClick={() => stop.mutate()}>Stop</button>}
        <button
          className="btn small ghost danger"
          disabled={del.isPending}
          onClick={() => confirm('Delete this environment with its disk and every file in it?') && del.mutate()}
        >
          Delete
        </button>
        <ErrorText error={restart.error ?? stop.error ?? del.error} />
        {showConsole && <ConsoleDialog env={env} onClose={() => setConsole(false)} />}
      </td>
    </tr>
  )
}

function FeatureForm({ feature, groups, images }: { feature: Feature; groups: Group[]; images: Image[] }) {
  const qc = useQueryClient()
  const c = feature.config
  const [f, setF] = useState({
    access: feature.access,
    groupIds: new Set(feature.groupIds),
    image: text(c.image, images[0]?.url),
    imageSha256: text(c.imageSha256),
    cpus: text(c.cpus, '2'),
    memoryMib: text(c.memoryMib, '4096'),
    diskGib: text(c.diskGib, '30'),
    network: c.network !== false,
    approval: text(c.approval, 'ask'),
    personalAuto: c.personalAuto !== false,
    commandTimeoutSecs: text(c.commandTimeoutSecs, '1800'),
    idleStopMinutes: text(c.idleStopMinutes, '120'),
    noticeAfterDays: text(c.noticeAfterDays, '30'),
    deleteAfterDays: text(c.deleteAfterDays, '14'),
    allowKeepRunning: c.allowKeepRunning !== false,
    sharedProjects: c.sharedProjects !== false,
    maxRunning: text(c.maxRunning, '20'),
  })
  const [dirty, setDirty] = useState(false)
  // "Other" is a URL or a path of the admin's own; it stays chosen while its field is empty
  const [other, setOther] = useState(() => !!f.image && !images.some((i) => i.url === f.image))
  const preset = other ? '' : (images.find((i) => i.url === f.image)?.url ?? images[0]?.url ?? '')
  const set = (patch: Partial<typeof f>) => {
    setF({ ...f, ...patch })
    setDirty(true)
  }
  const int = (s: string, fallback: number) => {
    const n = Math.round(Number(s))
    return Number.isFinite(n) && n >= 0 ? n : fallback
  }
  const save = useMutation({
    mutationFn: () =>
      api.put('/admin/desktop/features/cloud', {
        access: f.access,
        groupIds: [...f.groupIds],
        config: {
          image: f.image.trim(),
          imageSha256: f.imageSha256.trim(),
          cpus: int(f.cpus, 2),
          memoryMib: int(f.memoryMib, 4096),
          diskGib: int(f.diskGib, 30),
          network: f.network,
          approval: f.approval,
          personalAuto: f.personalAuto,
          commandTimeoutSecs: int(f.commandTimeoutSecs, 1800),
          idleStopMinutes: int(f.idleStopMinutes, 120),
          noticeAfterDays: int(f.noticeAfterDays, 30),
          deleteAfterDays: int(f.deleteAfterDays, 14),
          allowKeepRunning: f.allowKeepRunning,
          sharedProjects: f.sharedProjects,
          maxRunning: int(f.maxRunning, 20),
        },
      }),
    onSuccess: () => {
      setDirty(false)
      qc.invalidateQueries({ queryKey: ['admin-desktop'] })
      qc.invalidateQueries({ queryKey: ['admin-cloud'] })
      qc.invalidateQueries({ queryKey: ['cloud'] })
    },
  })
  const num = (label: string, key: keyof typeof f, hint?: string) => (
    <label className="field">
      <span>{label}</span>
      <input className="input" inputMode="numeric" value={String(f[key])} onChange={(e) => set({ [key]: e.target.value })} />
      {hint && <div className="hint">{hint}</div>}
    </label>
  )
  return (
    <div className="card feature-card">
      <div className="row">
        <h3 className="grow">Cloud environments</h3>
        {f.access === 'nobody' ? <span className="badge">off</span> : f.access === 'all' ? <span className="badge accent">everyone</span> : <span className="badge warn">{f.groupIds.size} groups</span>}
      </div>
      <p className="muted" style={{ marginTop: 0 }}>
        Who may have one. The server needs QEMU (<code>qemu-system-*</code>, <code>qemu-img</code>) and access to <code>/dev/kvm</code>; see the help for the settings.
      </p>
      <AccessPicker
        name="access-cloud"
        access={f.access}
        options={[['nobody', 'Nobody'], ['all', 'Everyone'], ['groups', 'Only these groups']]}
        groupIds={f.groupIds}
        groups={groups}
        onChange={(access, groupIds) => set({ access, groupIds })}
      />
      {f.access !== 'nobody' && (
        <>
          <div className="two-col">
            <div className="field">
              <span>System image</span>
              <select
                className="input"
                aria-label="System image"
                value={other ? 'other' : preset}
                onChange={(e) => {
                  if (e.target.value === 'other') {
                    setOther(true)
                    set({ image: '', imageSha256: '' })
                  } else {
                    setOther(false)
                    set({ image: e.target.value, imageSha256: '' })
                  }
                }}
              >
                {images.map((i) => (
                  <option key={i.url} value={i.url}>{i.name}</option>
                ))}
                <option value="other">Other: a URL or a path on the server…</option>
              </select>
              {other ? (
                <input className="input mono" style={{ marginTop: 6 }} aria-label="Image URL or path" placeholder="https://…/image.qcow2 or /srv/images/…" value={f.image} onChange={(e) => set({ image: e.target.value })} autoFocus />
              ) : (
                <div className="hint mono" style={{ wordBreak: 'break-all' }}>{preset}</div>
              )}
              <div className="hint">
                A cloud image with cloud-init and systemd (qcow2 or raw), downloaded once. New environments start from it; existing ones keep theirs. Older releases (Debian 12, Ubuntu 22.04, EL 9) don't work: their C library is too old for the runner.
              </div>
            </div>
            <label className="field">
              <span>Its SHA-256 (optional)</span>
              <input className="input mono" value={f.imageSha256} onChange={(e) => set({ imageSha256: e.target.value })} />
            </label>
          </div>
          <div className="two-col">
            <p className="faint" style={{ gridColumn: '1 / -1', margin: 0, fontSize: 13 }}>
              The size applies to every environment the next time it starts; running ones keep theirs until they are restarted (below, or on their owner's page).
            </p>
            {num('Processors', 'cpus')}
            {num('Memory (MiB)', 'memoryMib')}
            {num('Disk (GiB)', 'diskGib', 'Only what is written takes space on the server. A disk only grows: a smaller value leaves larger disks as they are.')}
            {num('Environments running at once', 'maxRunning', 'On this server, everyone together.')}
            {num('Seconds a command may run', 'commandTimeoutSecs', 'Commands started in the background have no limit.')}
            <label className="field">
              <span>Before commands and file changes</span>
              <select className="input" value={f.approval} onChange={(e) => set({ approval: e.target.value })}>
                <option value="ask">The person confirms each one in the chat</option>
                <option value="auto">Run without asking</option>
              </select>
            </label>
          </div>
          <div className="two-col">
            {num('Stop after minutes without use', 'idleStopMinutes', '0: never. Its disk stays; it starts again when it is needed.')}
            {num('Ask whether still needed after days without use', 'noticeAfterDays', '0: never. The owner sees it on the environment’s page.')}
            {num('Delete days after asking, without an answer', 'deleteAfterDays', '0: never. Deleted with its disk and every file in it.')}
          </div>
          <div className="row" style={{ gap: 18, marginTop: 6 }}>
            <label className="check">
              <input type="checkbox" checked={f.network} onChange={(e) => set({ network: e.target.checked })} /> Environments may reach the network (package installs, git)
            </label>
            <label className="check">
              <input type="checkbox" checked={f.personalAuto} disabled={f.approval !== 'ask'} onChange={(e) => set({ personalAuto: e.target.checked })} /> People may let commands and file changes run without asking, per project
            </label>
            <label className="check">
              <input type="checkbox" checked={f.allowKeepRunning} onChange={(e) => set({ allowKeepRunning: e.target.checked })} /> People may keep theirs running while it isn't used
            </label>
            <label className="check">
              <input type="checkbox" checked={f.sharedProjects} onChange={(e) => set({ sharedProjects: e.target.checked })} /> Projects may have an environment of their own
            </label>
          </div>
        </>
      )}
      <ErrorText error={save.error} />
      <div className="actions">
        <button className="btn primary" disabled={!dirty || save.isPending} onClick={() => save.mutate()}>{save.isPending ? 'Saving…' : dirty ? 'Save' : 'Saved'}</button>
      </div>
    </div>
  )
}
