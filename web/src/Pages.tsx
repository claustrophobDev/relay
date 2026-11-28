import { useEffect, useState, type FormEvent, type ReactNode } from 'react'
import { Activity, ArrowLeft, ChevronRight, CircleHelp, KeyRound, Layers3, Mail, MessageSquare, Plus, Send, Settings, Square, Users } from 'lucide-react'
import type { Api } from './api'
import { Modal, Secret } from './App'
import { EventList } from './Editor'
import { date, type Identity, type Integration, type IntegrationKind, type Member, type Run, type RunDetail } from './model'

function SectionHeader({ title, subtitle, action }: { title: string; subtitle: string; action?: ReactNode }) {
  return <header className="page-header section-header">
    <div><div className="breadcrumbs">Workspace <ChevronRight size={13} /> {title}</div><h1>{title}</h1><p>{subtitle}</p></div>
    {action}
  </header>
}

function Empty({ title, icon, children }: { title: string; icon: ReactNode; children?: ReactNode }) {
  return <div className="list-empty"><span className="empty-icon">{icon}</span><h3>{title}</h3>{children && <p>{children}</p>}</div>
}

const providers = {
  telegram: { label: 'Telegram', icon: Send, fields: [['bot_token', 'Bot token', true], ['chat_id', 'Chat ID or @channel', false]] },
  discord: { label: 'Discord', icon: MessageSquare, fields: [['webhook_url', 'Discord webhook URL', true]] },
  email: { label: 'Email', icon: Mail, fields: [['api_key', 'Resend API key', true], ['from', 'Verified sender', false]] },
} as const

export function Integrations({ api, integrations, owner, onUpdate }: { api: Api; integrations: Integration[]; owner: boolean; onUpdate: () => Promise<void> }) {
  const [editing, setEditing] = useState<false | true | Integration>(false)
  const [error, setError] = useState('')
  async function remove(item: Integration) {
    if (!window.confirm('Remove the integration “' + item.name + '”?')) return
    setError('')
    try { await api('/api/integrations/' + item.id, 'DELETE'); await onUpdate() }
    catch (error) { setError((error as Error).message) }
  }

  return <section className="workspace-page">
    <SectionHeader title="Integrations" subtitle="Manage the connections used by your workflow actions."
      action={owner && <button className="button primary" onClick={() => setEditing(true)}><Plus size={16} /> Add integration</button>} />
    <div className="page-scroller">
      {error && <p className="notice error-text" role="alert">{error}</p>}
      {!integrations.length ? <Empty icon={<Layers3 size={24} />} title="No integrations connected">
        {owner ? 'Connect Telegram, Discord, or Resend to send messages from a workflow.' : 'A workspace owner can add integrations.'}
      </Empty> : <div className="table">
        <div className="table-header integration-row"><span>Connection</span><span>Provider</span><span>Added</span>{owner && <span>Manage</span>}</div>
        {integrations.map((item) => {
          const { icon: Icon, label } = providers[item.kind]
          return <div className="table-row integration-row" key={item.id}>
            <strong className="with-icon"><span className="mini-icon"><Icon size={17} /></span>{item.name}</strong>
            <span>{label}</span><span>{date(item.created_at)}</span>
            {owner && <span className="manage"><button className="button small" onClick={() => setEditing(item)}>Replace</button>
              <button className="button small danger" onClick={() => void remove(item)}>Remove</button></span>}
          </div>
        })}
      </div>}
      <div className="notice secondary"><KeyRound size={17} /><p>Credentials are encrypted and can only be replaced by a workspace owner.</p></div>
    </div>
    {editing && <IntegrationForm item={editing === true ? undefined : editing} api={api} onClose={() => setEditing(false)} onSaved={onUpdate} />}
  </section>
}

function IntegrationForm({ item, api, onClose, onSaved }: { item?: Integration; api: Api; onClose: () => void; onSaved: () => Promise<void> }) {
  const [name, setName] = useState(item?.name ?? '')
  const [kind, setKind] = useState<IntegrationKind>(item?.kind ?? 'telegram')
  const [fields, setFields] = useState<Record<string, string>>({})
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function save(event: FormEvent) {
    event.preventDefault()
    setBusy(true); setError('')
    try {
      await api('/api/integrations' + (item ? '/' + item.id : ''), item ? 'PUT' : 'POST', { name, kind, credentials: fields })
      await onSaved(); onClose()
    } catch (error) { setError((error as Error).message) } finally { setBusy(false) }
  }
  return <Modal title={item ? 'Replace integration credentials' : 'Add integration'} onClose={() => { if (!busy) onClose() }}>
    <form className="fields" onSubmit={(event) => void save(event)}>
      <label className="field"><span>Name</span><input autoFocus required value={name} onChange={(event) => setName(event.target.value)} /></label>
      <label className="field"><span>Provider</span><select value={kind} disabled={Boolean(item)} onChange={(event) => {
        setKind(event.target.value as IntegrationKind); setFields({})
      }}>{Object.entries(providers).map(([id, provider]) => <option key={id} value={id}>{provider.label}</option>)}</select></label>
      {providers[kind].fields.map(([id, label, secret]) => <label className="field" key={id}><span>{label}</span>
        <input type={secret ? 'password' : 'text'} autoComplete="off" required value={fields[id] ?? ''}
          onChange={(event) => setFields({ ...fields, [id]: event.target.value })} /></label>)}
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="form-actions"><button className="button" disabled={busy} type="button" onClick={onClose}>Cancel</button>
        <button className="button primary" disabled={busy} type="submit">{busy ? 'Saving…' : 'Save integration'}</button></div>
    </form>
  </Modal>
}

export function Runs({ api, canEdit, workflow, current, onSelect, onClearFilter }: {
  api: Api; canEdit: boolean; workflow?: string; current?: string;
  onSelect: (id?: string) => void; onClearFilter: () => void;
}) {
  const [runs, setRuns] = useState<Run[]>([])
  const [detail, setDetail] = useState<RunDetail | null>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(true)
  const [cancelling, setCancelling] = useState(false)
  const [before, setBefore] = useState<string>()
  const [resume, setResume] = useState(0)

  useEffect(() => { setBefore(undefined) }, [workflow])
  useEffect(() => {
    let active = true
    let timer: number | undefined
    const query = new URLSearchParams()
    if (workflow) query.set('workflow', workflow)
    if (before) query.set('before', before)
    async function poll() {
      try {
        const list = await api<Run[]>('/api/runs?' + query)
        if (active) setRuns(list)
      } catch (error) { if (active) setError((error as Error).message) }
      finally {
        if (active) {
          setLoading(false)
          if (!before) timer = window.setTimeout(poll, 2200)
        }
      }
    }
    void poll()
    return () => { active = false; window.clearTimeout(timer) }
  }, [api, workflow, before, resume])

  useEffect(() => {
    let active = true
    let timer: number | undefined
    setDetail(null)
    if (!current) return
    async function poll() {
      try {
        const value = await api<RunDetail>('/api/runs/' + current)
        if (!active) return
        setDetail(value)
        if (isActive(value.run)) timer = window.setTimeout(poll, 1000)
      } catch (error) {
        if (!active) return
        setError((error as Error).message)
        timer = window.setTimeout(poll, 3500)
      }
    }
    void poll()
    return () => { active = false; window.clearTimeout(timer) }
  }, [api, current, resume])

  async function cancel(run: Run) {
    setCancelling(true); setError('')
    try {
      await api('/api/runs/' + run.id + '/cancel', 'POST')
      setResume((value) => value + 1)
    } catch (error) { setError((error as Error).message) } finally { setCancelling(false) }
  }

  return <section className="workspace-page">
    <SectionHeader title="Runs" subtitle="Inspect execution history, node inputs, and the saved workflow versions."
      action={workflow && <button className="button" onClick={onClearFilter}>Show all workflows</button>} />
    <div className="page-scroller">
      {error && <p className="notice error-text" role="alert">{error}</p>}
      {current ? <>
        <button className="button small back-link" onClick={() => onSelect(undefined)}><ArrowLeft size={16} /> Back to runs</button>
        {detail ? <div className="run-detail">
          <div className="run-overview">
            <div><h2>{detail.run.workflow_name}</h2><span className="muted">Version {detail.run.version} · {detail.run.source} · {date(detail.run.created_at)}</span></div>
            <span className={'badge run-badge ' + detail.run.status}>{detail.run.status}</span>
            {canEdit && isActive(detail.run) && <button className="button danger"
              disabled={cancelling || detail.run.cancel_requested} onClick={() => void cancel(detail.run)}>
              <Square size={14} /> {detail.run.cancel_requested ? 'Cancelling…' : 'Cancel run'}</button>}
          </div>
          {detail.run.error && <p className="notice error-text">{detail.run.error}</p>}
          <h3>Node events</h3>
          {detail.events.length ? <EventList events={detail.events} nodes={detail.graph.nodes} />
            : <p className="muted">{isActive(detail.run) ? 'Waiting for the first node event…' : 'No node events were recorded.'}</p>}
          <details className="snapshot"><summary>Workflow version JSON</summary><pre>{JSON.stringify(detail.graph, null, 2)}</pre></details>
        </div> : <p className="muted">Loading run…</p>}
      </> : loading ? <p className="muted">Loading runs…</p> : <>
        {runs.length ? <div className="table"><div className="table-header run-row"><span>Workflow</span><span>Status</span><span>Started with</span><span>Created</span><span /></div>
          {runs.map((run) => <button className="table-row run-row" key={run.id} onClick={() => onSelect(run.id)}>
            <strong>{run.workflow_name} <small>v{run.version}</small></strong>
            <span className={'badge run-badge ' + run.status}>{run.status}</span><span>{run.source}</span>
            <span>{date(run.created_at)}</span><ChevronRight size={17} /></button>)}
        </div> : <Empty title={before ? 'No more runs' : 'No runs yet'} icon={<Activity size={24} />}>Runs appear here once a workflow is queued.</Empty>}
        <div className="form-actions">
          {before && <button className="button" onClick={() => setBefore(undefined)}>Latest runs</button>}
          {runs.length === 50 && <button className="button" onClick={() => setBefore(runs[49].created_at)}>Older runs</button>}
        </div>
      </>}
    </div>
  </section>
}

function isActive(run: Run) { return run.status === 'queued' || run.status === 'running' }

export function SettingsPage({ api, identity }: { api: Api; identity: Identity }) {
  const [members, setMembers] = useState<Member[]>([])
  const [modal, setModal] = useState<'member' | 'workspace' | null>(null)
  const [error, setError] = useState('')
  const owner = identity.member.role === 'owner'
  const refresh = async () => setMembers(await api<Member[]>('/api/members'))
  useEffect(() => {
    if (owner) api<Member[]>('/api/members').then(setMembers).catch((error: Error) => setError(error.message))
  }, [api, owner])

  async function revoke(member: Member) {
    if (!window.confirm('Revoke workspace access for ' + member.name + '?')) return
    try { await api('/api/members/' + member.id, 'DELETE'); await refresh() }
    catch (error) { setError((error as Error).message) }
  }
  return <section className="workspace-page">
    <SectionHeader title="Settings" subtitle="Workspace identity and access."
      action={owner && <button className="button" onClick={() => setModal('workspace')}><Plus size={16} /> New workspace</button>} />
    <div className="page-scroller settings-content">
      {error && <p className="notice error-text" role="alert">{error}</p>}
      <section className="settings-block">
        <div className="settings-title"><Settings size={19} /><h2>Workspace</h2></div>
        <dl><div><dt>Name</dt><dd>{identity.workspace_name}</dd></div><div><dt>Workspace ID</dt><dd><code>{identity.member.workspace_id}</code></dd></div>
          <div><dt>Your role</dt><dd><span className="badge">{identity.member.role}</span></dd></div></dl>
      </section>
      {owner && <section className="settings-block">
        <div className="settings-title"><Users size={19} /><h2>Members</h2><button className="button small" onClick={() => setModal('member')}><Plus size={15} /> Add member</button></div>
        <div className="table member-table">
          {members.map((member) => <div className="table-row" key={member.id}><span className="avatar">{member.name.slice(0, 2).toUpperCase()}</span>
            <strong>{member.name}</strong><span className="badge">{member.role}</span>
            {member.role !== 'owner' && <button className="button small danger" onClick={() => void revoke(member)}>Revoke access</button>}</div>)}
        </div>
      </section>}
      <div className="notice secondary"><CircleHelp size={17} /><p>Editors can build and run workflows. Viewers can open graphs and run history.</p></div>
    </div>
    {modal && <AccessForm kind={modal} api={api} onClose={() => { setModal(null); if (owner) void refresh().catch((error: Error) => setError(error.message)) }} />}
  </section>
}

function AccessForm({ kind, api, onClose }: { kind: 'member' | 'workspace'; api: Api; onClose: () => void }) {
  const [name, setName] = useState('')
  const [role, setRole] = useState('editor')
  const [token, setToken] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  async function submit(event: FormEvent) {
    event.preventDefault()
    setBusy(true); setError('')
    try {
      const result = await api<{ token: string }>(kind === 'member' ? '/api/members' : '/api/workspaces', 'POST', { name, role })
      setToken(result.token)
    } catch (error) { setError((error as Error).message) } finally { setBusy(false) }
  }
  return <Modal title={kind === 'member' ? 'Add member' : 'New workspace'} onClose={() => { if (!busy) onClose() }}>
    {token ? <div className="fields"><Secret value={token} />
      {kind === 'workspace' && <p className="muted">Sign out and use this token to open the new workspace.</p>}
      <div className="form-actions"><button className="button primary" onClick={onClose}>Done</button></div>
    </div> : <form className="fields" onSubmit={(event) => void submit(event)}>
      <label className="field"><span>Name</span><input autoFocus required value={name} onChange={(event) => setName(event.target.value)} /></label>
      {kind === 'member' && <label className="field"><span>Role</span><select value={role} onChange={(event) => setRole(event.target.value)}>
        <option value="editor">Editor</option><option value="viewer">Viewer</option></select></label>}
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="form-actions"><button className="button primary" disabled={busy} type="submit">{busy ? 'Creating…' : 'Create access token'}</button></div>
    </form>}
  </Modal>
}
