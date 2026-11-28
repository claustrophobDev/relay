import { useCallback, useEffect, useMemo, useState, type FormEvent, type ReactNode } from 'react'
import {
  Activity, ArrowRight, ChevronDown, CircleAlert, Command, GitBranch, Layers3,
  LogOut, Play, Plus, Radio, Settings, Workflow as WorkflowIcon, X, Zap,
} from 'lucide-react'
import { client } from './api'
import { Editor, JsonArea } from './Editor'
import { Integrations, Runs, SettingsPage } from './Pages'
import { demoWorkflow, newWorkflow, type Identity, type Integration, type Json, type NodeEvent,
  type Run, type Workflow, type WorkflowNode, type WorkflowSummary } from './model'

type Section = 'workflows' | 'integrations' | 'runs' | 'settings'

export function App() {
  const [token, setToken] = useState(() => sessionStorage.getItem('relay.token') ?? '')
  const [identity, setIdentity] = useState<Identity | null>(null)
  const [startupError, setStartupError] = useState('')
  const api = useMemo(() => client(token), [token])

  useEffect(() => {
    let active = true
    if (!token) return
    api<Identity>('/api/me').then((result) => { if (active) setIdentity(result) })
      .catch((error: Error) => { if (active) setStartupError(error.message) })
    return () => { active = false }
  }, [api, token])

  async function connect(access: string) {
    const next = await client(access)<Identity>('/api/me')
    sessionStorage.setItem('relay.token', access)
    setStartupError('')
    setToken(access)
    setIdentity(next)
  }

  function signOut() {
    sessionStorage.removeItem('relay.token')
    setIdentity(null)
    setStartupError('')
    setToken('')
  }

  if (identity) return <Workspace key={identity.member.workspace_id} api={api} identity={identity} onSignOut={signOut} />
  if (token && !startupError) return <div className="surface-center"><Brand /><p className="muted">Opening workspace…</p></div>
  return <Login onConnect={connect} initialError={startupError} />
}

function Brand() {
  return <span className="brand"><span className="brand-glyph"><Zap size={20} strokeWidth={2.4} /></span><strong>Relay</strong></span>
}

function Login({ onConnect, initialError }: { onConnect: (token: string) => Promise<void>; initialError: string }) {
  const [value, setValue] = useState('')
  const [error, setError] = useState(initialError)
  const [busy, setBusy] = useState(false)
  async function submit(event: FormEvent) {
    event.preventDefault()
    setBusy(true); setError('')
    try { await onConnect(value.trim()) } catch (error) { setError((error as Error).message) }
    finally { setBusy(false) }
  }
  return <div className="login">
    <header><Brand /></header>
    <main className="login-layout">
      <form onSubmit={(event) => void submit(event)} className="login-form">
        <span className="empty-icon"><Command size={26} /></span>
        <h1>Open your workspace</h1>
        <p>Enter the access token for your Relay workspace.</p>
        <label className="field"><span>Access token</span><input type="password" value={value} required minLength={32}
          onChange={(event) => setValue(event.target.value)} placeholder="Workspace access token" autoComplete="current-password" /></label>
        {error && <p role="alert" className="error-text">{error}</p>}
        <button disabled={busy} className="button primary" type="submit">{busy ? 'Connecting…' : 'Continue'}<ArrowRight size={17} /></button>
      </form>
      <div className="login-graph" aria-hidden="true">
        <div className="login-node tone-purple"><span className="step-icon"><Radio size={19} /></span><b>Webhook</b></div>
        <div className="login-node tone-amber"><span className="step-icon"><GitBranch size={19} /></span><b>Check data</b></div>
        <div className="login-node tone-green"><span className="step-icon"><Activity size={19} /></span><b>Run action</b></div>
      </div>
    </main>
  </div>
}

function Workspace({ api, identity, onSignOut }: { api: ReturnType<typeof client>; identity: Identity; onSignOut: () => void }) {
  const [section, setSection] = useState<Section>('workflows')
  const [items, setItems] = useState<WorkflowSummary[]>([])
  const [integrations, setIntegrations] = useState<Integration[]>([])
  const [workflow, setWorkflow] = useState<Workflow | null>(null)
  const [editorKey, setEditorKey] = useState(0)
  const [dirty, setDirty] = useState(false)
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [workflowRuns, setWorkflowRuns] = useState<string>()
  const [selectedRun, setSelectedRun] = useState<string>()
  const [modal, setModal] = useState<'run' | 'webhook' | null>(null)
  const canEdit = identity.member.role !== 'viewer'
  const owner = identity.member.role === 'owner'

  const refreshWorkflows = useCallback(async () => {
    const items = await api<WorkflowSummary[]>('/api/workflows')
    setItems(items)
    return items
  }, [api])
  const refreshIntegrations = useCallback(async () => {
    const items = await api<Integration[]>('/api/integrations')
    setIntegrations(items)
    return items
  }, [api])

  function setEditor(workflow: Workflow, changed = false) {
    setWorkflow(workflow)
    setEditorKey((key) => key + 1)
    setDirty(changed)
  }

  useEffect(() => {
    let active = true
    async function open() {
      try {
        const [items, integrations] = await Promise.all([refreshWorkflows(), refreshIntegrations()])
        const initial = items.length ? await api<Workflow>('/api/workflows/' + items[0].id) : canEdit ? demoWorkflow(integrations) : null
        if (active && initial) setEditor(initial, !initial.id)
      } catch (error) { if (active) setError((error as Error).message) }
      finally { if (active) setLoading(false) }
    }
    void open()
    return () => { active = false }
  }, [api, canEdit, refreshIntegrations, refreshWorkflows])

  async function loadWorkflow(id: string) {
    if (workflow?.id === id) { setSection('workflows'); return }
    if (dirty && !window.confirm('Discard unsaved workflow changes?')) return
    setBusy(true); setError('')
    try { setEditor(await api<Workflow>('/api/workflows/' + id)); setSection('workflows') }
    catch (error) { setError((error as Error).message) } finally { setBusy(false) }
  }

  function startDraft(demo = false) {
    if (dirty && !window.confirm('Discard unsaved workflow changes?')) return
    setEditor(demo ? demoWorkflow(integrations) : newWorkflow(), true)
    setSection('workflows'); setError('')
  }

  async function save() {
    if (!workflow || !canEdit || busy) return
    setBusy(true); setError('')
    try {
      const result = await api<Workflow>(
        '/api/workflows' + (workflow.id ? '/' + workflow.id : ''),
        workflow.id ? 'PUT' : 'POST',
        { name: workflow.name, graph: workflow.graph, version: workflow.version },
      )
      setWorkflow(result); setDirty(false)
      await refreshWorkflows()
    } catch (error) { setError((error as Error).message) } finally { setBusy(false) }
  }

  async function debug(node: WorkflowNode, input: Json) {
    const result = await api<{ events: NodeEvent[] }>('/api/debug', 'POST', { node, input })
    return result.events
  }

  function showRuns(workflowId?: string, runId?: string) {
    setWorkflowRuns(workflowId)
    setSelectedRun(runId)
    setSection('runs')
  }

  const activeItem = section === 'workflows' ? workflow?.id : undefined
  const nav = [
    { id: 'workflows', label: 'Workflows', icon: WorkflowIcon },
    { id: 'integrations', label: 'Integrations', icon: Layers3 },
    { id: 'runs', label: 'Runs', icon: Activity },
    { id: 'settings', label: 'Settings', icon: Settings },
  ] as const

  return <div className="shell">
    <aside className="sidebar">
      <div className="brand-area"><Brand /></div>
      <button className="workspace-switch" onClick={() => setSection('settings')} title="Workspace settings">
        <span className="avatar workspace-avatar">{identity.workspace_name.slice(0, 1).toUpperCase()}</span>
        <span><b>{identity.workspace_name}</b><small>Workspace</small></span><ChevronDown size={14} />
      </button>
      <nav aria-label="Workspace" className="nav">
        {nav.map(({ id, label, icon: Icon }) => <button key={id} className={'nav-link ' + (id === section ? 'active' : '')}
          aria-current={id === section ? 'page' : undefined}
          onClick={() => id === 'runs' ? showRuns() : setSection(id)}><Icon size={17} />{label}</button>)}
      </nav>
      <div className="library">
        <div className="library-heading"><span>Workflow library</span>{canEdit && <button className="icon-button" title="New workflow" aria-label="New workflow" onClick={() => startDraft()} disabled={busy || loading}><Plus size={17} /></button>}</div>
        {items.map((item) => <button className={'library-item ' + (activeItem === item.id ? 'active' : '')} key={item.id}
          disabled={busy} onClick={() => void loadWorkflow(item.id)}><WorkflowIcon size={16} /><span>{item.name}</span></button>)}
        {workflow && !workflow.id && <button className={'library-item ' + (section === 'workflows' ? 'active' : '')}
          onClick={() => setSection('workflows')}><GitBranch size={16} /><span>{workflow.name || 'Untitled workflow'}</span><i className="dot amber" /></button>}
        {canEdit && !items.length && !loading && <button className="library-item template-link" onClick={() => startDraft(true)}>
          <Radio size={16} /><span>Load webhook example</span></button>}
      </div>
      <div className="profile">
        <span className="avatar">{identity.member.name.slice(0, 2).toUpperCase()}</span>
        <span><b>{identity.member.name}</b><small>{identity.member.role}</small></span>
        <button className="icon-button" aria-label="Sign out" title="Sign out" onClick={() => {
          if (!dirty || window.confirm('Sign out and discard unsaved workflow changes?')) onSignOut()
        }}><LogOut size={16} /></button>
      </div>
    </aside>
    <main className="app-main">
      {error && <div className="banner" role="alert"><CircleAlert size={18} /><span>{error}</span><button className="icon-button" onClick={() => setError('')} aria-label="Dismiss error"><X size={16} /></button></div>}
      {loading ? <div className="surface-center muted">Loading workflows…</div> : <>
        {section === 'workflows' && (workflow ? <Editor key={editorKey} workflow={workflow} integrations={integrations}
          canEdit={canEdit} owner={owner} busy={busy} dirty={dirty}
          onChange={(item) => { setWorkflow(item); setDirty(true) }} onSave={() => void save()} onRun={() => setModal('run')}
          onHistory={() => showRuns(workflow.id)} onDebug={debug} onWebhook={() => setModal('webhook')} />
          : <div className="surface-center"><WorkflowIcon size={32} /><h2>No workflows yet</h2>
            {canEdit && <button className="button primary" onClick={() => startDraft()}><Plus size={17} /> New workflow</button>}</div>)}
        {section === 'integrations' && <Integrations api={api} integrations={integrations} owner={owner} onUpdate={async () => {
          const updated = await refreshIntegrations()
          const telegram = updated.find((item) => item.kind === 'telegram')
          if (telegram) setWorkflow((draft) => {
            if (!draft || draft.id || draft.graph.nodes[0]?.id !== 'webhook') return draft
            return { ...draft, graph: { ...draft.graph, nodes: draft.graph.nodes.map((node) =>
              node.id === 'send' && node.kind === 'telegram' && !node.config?.integration_id
                ? { ...node, config: { ...node.config, integration_id: telegram.id } } : node) } }
          })
        }} />}
        {section === 'runs' && <Runs api={api} canEdit={canEdit} workflow={workflowRuns} current={selectedRun}
          onSelect={setSelectedRun} onClearFilter={() => showRuns()} />}
        {section === 'settings' && <SettingsPage api={api} identity={identity} />}
      </>}
    </main>
    {modal === 'run' && workflow?.id && <RunDialog name={workflow.name} onClose={() => setModal(null)}
      onRun={async (input) => {
        const result = await api<Pick<Run, 'id'>>('/api/workflows/' + workflow.id + '/runs', 'POST', input)
        setModal(null); showRuns(workflow.id, result.id)
      }} />}
    {modal === 'webhook' && workflow?.id && <WebhookDialog id={workflow.id} owner={owner} configured={Boolean(workflow.webhook_configured)}
      onClose={() => setModal(null)} onRotate={async () => {
        const result = await api<{ path: string; secret: string }>('/api/workflows/' + workflow.id + '/webhook', 'POST')
        setWorkflow((current) => current && current.id === workflow.id ? { ...current, webhook_configured: true } : current)
        return result.secret
      }} />}
  </div>
}

export function Modal({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  useEffect(() => {
    const close = (event: KeyboardEvent) => { if (event.key === 'Escape') onClose() }
    window.addEventListener('keydown', close)
    return () => window.removeEventListener('keydown', close)
  }, [onClose])
  return <div className="modal-backdrop" onMouseDown={(event) => { if (event.target === event.currentTarget) onClose() }}>
    <section className="modal" role="dialog" aria-modal="true" aria-label={title}>
      <header><h2>{title}</h2><button className="icon-button" aria-label="Close dialog" onClick={onClose}><X size={19} /></button></header>
      {children}
    </section>
  </div>
}

function RunDialog({ name, onRun, onClose }: { name: string; onRun: (input: Json) => Promise<void>; onClose: () => void }) {
  const [input, setInput] = useState<Json>({})
  const [valid, setValid] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function submit(event: FormEvent) {
    event.preventDefault()
    if (!valid || busy) return
    setBusy(true); setError('')
    try { await onRun(input) } catch (error) { setError((error as Error).message) }
    finally { setBusy(false) }
  }
  return <Modal title="Run workflow" onClose={() => { if (!busy) onClose() }}>
    <form className="fields" onSubmit={(event) => void submit(event)}>
      <p className="muted">Launch the saved version of <strong>{name}</strong>.</p>
      <JsonArea label="Input JSON" value={input} onChange={setInput} onValidity={setValid} />
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="form-actions"><button className="button" type="button" onClick={onClose} disabled={busy}>Cancel</button>
        <button className="button primary" type="submit" disabled={busy || !valid}><Play size={15} /> {busy ? 'Queuing…' : 'Start run'}</button></div>
    </form>
  </Modal>
}

function WebhookDialog({ id, owner, configured, onClose, onRotate }: { id: string; owner: boolean; configured: boolean; onClose: () => void; onRotate: () => Promise<string> }) {
  const [secret, setSecret] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  async function rotate() {
    if (configured && !window.confirm('Replace the webhook signing key and invalidate the current key?')) return
    setBusy(true); setError('')
    try { setSecret(await onRotate()) } catch (error) { setError((error as Error).message) }
    finally { setBusy(false) }
  }
  return <Modal title="Webhook endpoint" onClose={onClose}>
    <div className="fields">
      <label className="field"><span>POST URL</span><input readOnly value={location.origin + '/hooks/' + id} onFocus={(event) => event.target.select()} /></label>
      <p className="muted">Send the Unix time in <code>X-Relay-Timestamp</code> and <code>sha256=&lt;hex&gt;</code> in <code>X-Relay-Signature</code>.
        Sign the timestamp, a dot and the original request body with HMAC-SHA256.</p>
      {secret && <Secret value={secret} label="Signing key" />}
      {error && <p className="error-text" role="alert">{error}</p>}
      {owner && <div className="form-actions"><button className="button primary" disabled={busy} onClick={() => void rotate()}>
        {busy ? 'Generating…' : configured ? 'Rotate signing key' : 'Generate signing key'}</button></div>}
    </div>
  </Modal>
}

export function Secret({ value, label = 'Access token' }: { value: string; label?: string }) {
  return <div className="secret"><label className="field"><span>{label}</span><input value={value} readOnly
    onFocus={(event) => event.target.select()} /></label><small>Copy this value now. It is shown only once.</small></div>
}
