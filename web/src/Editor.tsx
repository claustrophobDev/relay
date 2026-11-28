import { useEffect, useMemo, useState } from 'react'
import {
  applyEdgeChanges, applyNodeChanges, Background, BackgroundVariant, Handle, MiniMap, Panel,
  Position, ReactFlow, useReactFlow, type Connection, type Edge, type EdgeChange, type Node,
  type NodeChange, type NodeProps,
} from '@xyflow/react'
import {
  ArrowDownLeft, ChevronDown, ChevronRight, CircleHelp, Clock3, Crosshair, Expand,
  FlaskConical, Grid2X2, Minus, Play, Plus, Save, Search, Settings2, Trash2, X,
} from 'lucide-react'
import {
  defaultConfig, edgeId, isTrigger, newNode, nodeTypes, pretty,
  type Graph, type GraphEdge, type Integration, type Json, type NodeEvent, type NodeKind,
  type Port, type Workflow, type WorkflowNode,
} from './model'

type FlowNode = Node<{ node: WorkflowNode }, 'step'>

function StepNode({ data: { node }, selected }: NodeProps<FlowNode>) {
  const { icon: Icon, tone, name } = nodeTypes[node.kind]
  return (
    <div className={'step tone-' + tone + (selected ? ' selected' : '')}>
      {!isTrigger(node.kind) && <Handle id="in" type="target" position={Position.Left} aria-label="Input" />}
      <div className="step-top"><span className="step-icon"><Icon size={17} /></span><span>{name}</span></div>
      <div className="step-name" title={node.label}>{node.label}</div>
      {node.kind === 'if' ? <>
        <span className="port-label positive">True</span>
        <Handle id="true" type="source" position={Position.Right} className="port-true" aria-label="True output" />
        <span className="port-label negative">False</span>
        <Handle id="false" type="source" position={Position.Right} className="port-false" aria-label="False output" />
      </> : <Handle id="out" type="source" position={Position.Right} aria-label="Output" />}
    </div>
  )
}

const renderNode = { step: StepNode }

type EditorProps = {
  workflow: Workflow
  integrations: Integration[]
  canEdit: boolean
  owner: boolean
  busy: boolean
  dirty: boolean
  onChange: (workflow: Workflow) => void
  onSave: () => void
  onRun: () => void
  onHistory: () => void
  onDebug: (node: WorkflowNode, input: Json) => Promise<NodeEvent[]>
  onWebhook: () => void
}

export function Editor(props: EditorProps) {
  const { workflow, integrations, canEdit, busy, dirty, onChange } = props
  const [selected, setSelected] = useState<string | null>(null)
  const [selectedEdge, setSelectedEdge] = useState<string | null>(null)
  const [palette, setPalette] = useState(false)
  const [query, setQuery] = useState('')
  const [map, setMap] = useState(false)
  const [invalidFields, setInvalidFields] = useState<string[]>([])
  const node = workflow.graph.nodes.find((node) => node.id === selected)
  const enabled = canEdit && !busy
  const setGraph = (graph: Graph) => onChange({ ...workflow, graph })

  const nodes = useMemo<FlowNode[]>(() => workflow.graph.nodes.map((node) => ({
    id: node.id, type: 'step', data: { node }, selected: selected === node.id,
    position: { x: node.x, y: node.y },
  })), [workflow.graph.nodes, selected])
  const edges = useMemo<Edge[]>(() => workflow.graph.edges.map((edge) => ({
    id: edgeId(edge), source: edge.from, sourceHandle: edge.port, target: edge.to, targetHandle: 'in',
    selected: edgeId(edge) === selectedEdge,
    type: 'smoothstep', label: edge.port === 'out' ? undefined : edge.port.toUpperCase(),
    className: 'wire-' + edge.port, labelShowBg: true, labelBgPadding: [5, 4], labelBgBorderRadius: 4,
  })), [workflow.graph.edges, selectedEdge])

  function select(id: string | null) {
    setSelected(id)
    setSelectedEdge(null)
    setInvalidFields([])
  }

  function changeNodes(changes: NodeChange<FlowNode>[]) {
    const edits = changes.filter((change) => change.type === 'position' || change.type === 'remove')
    if (!enabled || !edits.length) return
    const moved = applyNodeChanges(edits, nodes)
    const remaining = new Set(moved.map((node) => node.id))
    setGraph({
      nodes: moved.map(({ data, position }) => ({ ...data.node, x: position.x, y: position.y })),
      edges: workflow.graph.edges.filter(({ from, to }) => remaining.has(from) && remaining.has(to)),
    })
    if (selected && !remaining.has(selected)) select(null)
  }

  function changeEdges(changes: EdgeChange[]) {
    if (!enabled || !changes.some((change) => change.type === 'remove')) return
    const ids = new Set(applyEdgeChanges(changes, edges).map((edge) => edge.id))
    setGraph({ ...workflow.graph, edges: workflow.graph.edges.filter((edge) => ids.has(edgeId(edge))) })
  }

  function canConnect(connection: Connection | Edge) {
    const to = workflow.graph.nodes.find((node) => node.id === connection.target)
    return Boolean(enabled && to && connection.source !== connection.target && !isTrigger(to.kind)
      && !workflow.graph.edges.some((edge) => edge.from === connection.source && edge.to === connection.target && edge.port === connection.sourceHandle)
      && (to.kind === 'collect' || !workflow.graph.edges.some((edge) => edge.to === connection.target)))
  }

  function connect(connection: Connection) {
    if (!canConnect(connection)) return
    const edge = { from: connection.source, to: connection.target, port: (connection.sourceHandle ?? 'out') as Port }
    setGraph({ ...workflow.graph, edges: [...workflow.graph.edges, edge] })
  }

  function add(kind: NodeKind) {
    const current = isTrigger(kind) ? workflow.graph.nodes.find((node) => isTrigger(node.kind)) : undefined
    if (current) {
      const replacement = { ...current, kind, label: nodeTypes[kind].name, config: defaultConfig(kind) }
      setGraph({ ...workflow.graph, nodes: workflow.graph.nodes.map((node) => node.id === current.id ? replacement : node) })
      select(current.id)
    } else {
      const last = node ?? workflow.graph.nodes.at(-1)
      const item = newNode(kind, last ? last.x + 248 : 80, last ? last.y : 100)
      setGraph({ ...workflow.graph, nodes: [...workflow.graph.nodes, item] })
      select(item.id)
    }
    setPalette(false)
    setQuery('')
  }

  function editNode(updated: WorkflowNode) {
    setGraph({ ...workflow.graph, nodes: workflow.graph.nodes.map((item) => item.id === updated.id ? updated : item) })
  }

  useEffect(() => {
    function keydown(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
        event.preventDefault()
        if (enabled && dirty && !invalidFields.length) props.onSave()
      }
      if (event.key === 'Escape') setPalette(false)
    }
    window.addEventListener('keydown', keydown)
    return () => window.removeEventListener('keydown', keydown)
  }, [enabled, dirty, invalidFields.length, props])

  return (
    <section className="editor workspace-page">
      <header className="page-header editor-header">
        <div className="title-area">
          <div className="breadcrumbs">Workflows <ChevronRight size={13} /> Editor</div>
          <div className="workflow-heading">
            <input aria-label="Workflow name" value={workflow.name} maxLength={100}
              readOnly={!enabled} onChange={(e) => onChange({ ...workflow, name: e.target.value })} />
            <span className={'badge ' + (dirty ? 'draft' : '')}>{dirty ? 'Draft' : 'v' + workflow.version}</span>
          </div>
        </div>
        <div className="header-actions">
          <button className="button" onClick={props.onSave} disabled={!enabled || !dirty || invalidFields.length > 0}><Save size={15} /> Save</button>
          <button className="button primary" onClick={props.onRun} disabled={!enabled || !workflow.id || dirty || invalidFields.length > 0}><Play size={15} /> Run workflow</button>
        </div>
      </header>
      <div className="editor-tabs">
        <button className="tab active"><Grid2X2 size={15} /> Graph</button>
        <button className="tab" onClick={props.onHistory} disabled={!workflow.id}><Clock3 size={15} /> Run history</button>
      </div>
      <div className="editor-main">
        <div className="canvas" aria-label="Workflow canvas">
          <ReactFlow nodes={nodes} edges={edges} nodeTypes={renderNode}
            onNodesChange={changeNodes} onEdgesChange={changeEdges} onConnect={connect}
            onNodeClick={(_, item) => select(item.id)} onPaneClick={() => { select(null); setPalette(false) }}
            onEdgeClick={(_, edge) => { select(null); setSelectedEdge(edge.id) }} isValidConnection={canConnect} nodesDraggable={enabled}
            nodesConnectable={enabled} deleteKeyCode={enabled ? ['Backspace', 'Delete'] : null}
            fitView fitViewOptions={{ padding: 0.19, maxZoom: 1.06 }}
            minZoom={0.25} maxZoom={2} snapToGrid snapGrid={[10, 10]} colorMode="dark">
            <Background variant={BackgroundVariant.Dots} gap={19} size={1.05} color="#33303f" />
            <Panel position="bottom-left"><CanvasControls map={map} toggle={() => setMap(!map)} /></Panel>
            {map && <MiniMap pannable zoomable position="bottom-right" nodeColor="#8871ca" maskColor="#111018ae" />}
          </ReactFlow>
          <div className="palette-area">
              {canEdit && <button className="button add-node" disabled={busy} onClick={() => setPalette(!palette)} aria-expanded={palette}>
                <Plus size={17} /> Add node <ChevronDown size={14} />
              </button>}
              {palette && <div className="node-palette">
                <label className="search"><Search size={16} /><input autoFocus aria-label="Find a node" placeholder="Find a node…" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
                {(['Triggers', 'Logic', 'Actions'] as const).map((group) => {
                  const options = (Object.entries(nodeTypes) as [NodeKind, typeof nodeTypes[NodeKind]][])
                    .filter(([, item]) => item.group === group && (item.name + ' ' + item.summary).toLowerCase().includes(query.trim().toLowerCase()))
                  if (!options.length) return null
                  return <div className="palette-group" key={group}><p>{group}</p>{options.map(([kind, { name, icon: Icon, summary, tone }]) => (
                    <button key={kind} onClick={() => add(kind)} className={'palette-item tone-' + tone}>
                      <span className="step-icon"><Icon size={15} /></span><span><strong>{name}</strong><small>{summary}</small></span>
                    </button>
                  ))}</div>
                })}
              </div>}
          </div>
        </div>
        <aside className="inspector" aria-label="Node inspector">
          {node ? <Inspector key={node.id + node.kind} node={node} integrations={integrations} enabled={enabled}
            onChange={editNode} onClose={() => select(null)} onWebhook={props.onWebhook}
            owner={props.owner} webhookConfigured={Boolean(workflow.webhook_configured)} saved={Boolean(workflow.id && !dirty)}
            onDebug={props.onDebug}
            onValidity={(field, valid) => setInvalidFields((fields) => valid ? fields.filter((key) => key !== field) : [...new Set([...fields, field])])}
            onRemove={() => changeNodes([{ id: node.id, type: 'remove' }])} /> : (
            <><div className="inspector-heading"><Settings2 size={17} /><strong>Inspector</strong></div>
              <div className="inspector-empty"><span className="empty-icon"><ArrowDownLeft size={23} /></span>
                <h3>Select a node</h3><p>Open node settings, change parameters, or inspect a test execution.</p></div></>
          )}
        </aside>
      </div>
      <footer className="editor-footer">
        <span><i className={dirty ? 'dot amber' : 'dot green'} />{dirty ? 'Unsaved changes' : 'Saved to workspace'}</span>
        <span>{nodes.length} {nodes.length === 1 ? 'node' : 'nodes'} <b>·</b> {edges.length} {edges.length === 1 ? 'connection' : 'connections'}</span>
        <span title="Save workflow"><kbd>Ctrl</kbd> + <kbd>S</kbd></span>
      </footer>
    </section>
  )
}

function CanvasControls({ map, toggle }: { map: boolean; toggle: () => void }) {
  const flow = useReactFlow()
  return <div className="canvas-controls">
    <button className="icon-button" title="Zoom out" aria-label="Zoom out" onClick={() => void flow.zoomOut({ duration: 150 })}><Minus size={17} /></button>
    <button className="icon-button" title="Zoom in" aria-label="Zoom in" onClick={() => void flow.zoomIn({ duration: 150 })}><Plus size={17} /></button>
    <button className="icon-button" title="Fit graph" aria-label="Fit graph" onClick={() => void flow.fitView({ padding: 0.18, duration: 220, maxZoom: 1.06 })}><Expand size={16} /></button>
    <button className={'icon-button ' + (map ? 'on' : '')} title="Toggle minimap" aria-label="Toggle minimap" aria-pressed={map} onClick={toggle}><Crosshair size={17} /></button>
  </div>
}
export function JsonArea({ label, value, onChange, onValidity, readOnly = false, rows = 5 }: {
  label: string; value: Json; onChange: (value: Json) => void; onValidity?: (valid: boolean) => void; readOnly?: boolean; rows?: number
}) {
  const [raw, setRaw] = useState(() => pretty(value))
  const [error, setError] = useState(false)
  useEffect(() => { setRaw(pretty(value)); setError(false) }, [readOnly])
  return <label className="field">
    <span>{label}</span>
    <textarea rows={rows} value={raw} readOnly={readOnly} spellCheck={false} aria-invalid={error} onChange={(e) => {
      const input = e.target.value
      setRaw(input)
      try {
        onChange(JSON.parse(input) as Json)
        setError(false)
        onValidity?.(true)
      } catch {
        setError(true)
        onValidity?.(false)
      }
    }} />
    {error && <small className="error-text">Enter valid JSON.</small>}
  </label>
}

function Inspector({ node, integrations, enabled, saved, webhookConfigured, owner, onChange, onClose, onDebug, onRemove, onWebhook, onValidity }: {
  node: WorkflowNode; integrations: Integration[]; enabled: boolean; saved: boolean; webhookConfigured: boolean; owner: boolean
  onChange: (node: WorkflowNode) => void; onClose: () => void; onDebug: (node: WorkflowNode, input: Json) => Promise<NodeEvent[]>
  onRemove: () => void; onWebhook: () => void; onValidity: (field: string, valid: boolean) => void
}) {
  const [tab, setTab] = useState<'setup' | 'debug'>('setup')
  const [debugInput, setDebugInput] = useState<Json>({})
  const [validInput, setValidInput] = useState(true)
  const [configValid, setConfigValid] = useState<string[]>([])
  const [events, setEvents] = useState<NodeEvent[]>([])
  const [running, setRunning] = useState(false)
  const [error, setError] = useState('')
  const meta = nodeTypes[node.kind]
  const Icon = meta.icon
  const config = node.config ?? {}
  const update = (key: string, value: Json) => onChange({ ...node, config: { ...config, [key]: value } })
  const configJson = (key: string, label: string, value: Json = config[key] ?? null) => (
    <JsonArea label={label} value={value} readOnly={!enabled} onChange={(next) => update(key, next)}
      onValidity={(valid) => validate(key, valid)} />
  )

  function validate(field: string, valid: boolean) {
    onValidity(field, valid)
    setConfigValid((current) => valid ? current.filter((key) => key !== field) : [...new Set([...current, field])])
  }

  async function test() {
    if (meta.group === 'Actions' && !window.confirm('This sends a real request to the configured destination. Continue?')) return
    setRunning(true); setError(''); setEvents([])
    try { setEvents(await onDebug(node, debugInput)) } catch (error) { setError((error as Error).message) }
    finally { setRunning(false) }
  }

  return <>
    <div className="inspector-heading"><Settings2 size={17} /><strong>Inspector</strong><button className="icon-button close" onClick={onClose} aria-label="Close inspector"><X size={16} /></button></div>
    <div className={'inspector-node tone-' + meta.tone}><span className="step-icon"><Icon size={19} /></span><div><strong>{node.label}</strong><small>{meta.name}</small></div></div>
    <div className="inspector-tabs">
      <button className={'tab ' + (tab === 'setup' ? 'active' : '')} onClick={() => setTab('setup')}>Setup</button>
      <button className={'tab ' + (tab === 'debug' ? 'active' : '')} disabled={!enabled} onClick={() => setTab('debug')}><FlaskConical size={14} /> Debug</button>
    </div>
    <div className="inspector-content">
      <div className="fields" hidden={tab !== 'setup'}>
        <label className="field"><span>Node name</span><input value={node.label} disabled={!enabled} onChange={(e) => onChange({ ...node, label: e.target.value })} /></label>
        {node.kind === 'webhook' && <>
          <div className="notice"><CircleHelp size={16} /><p>Requests require an HMAC signature. Save the workflow before configuring its endpoint.</p></div>
          {saved && <button className="button" onClick={onWebhook}>{webhookConfigured ? 'Webhook settings' : owner ? 'Configure webhook' : 'Webhook endpoint'}</button>}
        </>}
        {node.kind === 'manual' && <p className="muted">Run the saved workflow and supply a JSON payload.</p>}
        {node.kind === 'schedule' && <NumberField label="Interval in seconds" value={Number(config.seconds)} min={30} max={2592000} disabled={!enabled} onChange={(value) => update('seconds', value)} />}
        {node.kind === 'delay' && <NumberField label="Delay in milliseconds" value={Number(config.ms)} min={0} max={119999} disabled={!enabled} onChange={(value) => update('ms', value)} />}
        {(node.kind === 'if' || node.kind === 'filter') && <PredicateFields value={config.predicate}
          enabled={enabled} onChange={(value) => update('predicate', value)} onValidity={(valid) => validate('predicate', valid)} />}
        {node.kind === 'transform' && <>
          {configJson('template', 'JSON template')}
          <p className="muted template-help">Use <code>{'{"$path":"/field"}'}</code> for a JSON value or <code>{'{{ /field }}'}</code> inside a string.</p>
        </>}
        {node.kind === 'collect' && <p className="muted">Waits for all incoming connections. Available outputs are collected into an array.</p>}
        {node.kind === 'http' && <>
          <label className="field"><span>Method</span><select value={String(config.method)} disabled={!enabled} onChange={(e) => update('method', e.target.value)}>
            {['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((method) => <option key={method}>{method}</option>)}
          </select></label>
          <label className="field"><span>Public URL</span><input type="text" value={String(config.url ?? '')} disabled={!enabled} onChange={(e) => update('url', e.target.value)} /></label>
          {configJson('body', 'JSON body')}
        </>}
        {(node.kind === 'telegram' || node.kind === 'discord' || node.kind === 'email') && <>
          <label className="field"><span>Integration</span><select value={String(config.integration_id ?? '')}
            disabled={!enabled} onChange={(e) => update('integration_id', e.target.value)}>
            <option value="">Select {meta.name} integration</option>
            {integrations.filter((item) => item.kind === node.kind).map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
          </select></label>
          {node.kind === 'email' && <>{configJson('to', 'Recipient template')}{configJson('subject', 'Subject template')}</>}
          {configJson('message', 'Message template')}
          <p className="muted template-help">Enter a JSON string or a <code>$path</code> reference.</p>
        </>}
        {!isTrigger(node.kind) && <div className="field-row">
          <NumberField label="Timeout (ms)" value={node.timeout_ms} min={10} max={120000} disabled={!enabled} onChange={(value) => onChange({ ...node, timeout_ms: value })} />
          <NumberField label="Retries" value={node.retries} min={0} max={3} disabled={!enabled} onChange={(value) => onChange({ ...node, retries: value })} />
        </div>}
        {enabled && !isTrigger(node.kind) && <button className="button danger remove-node" onClick={onRemove}><Trash2 size={15} /> Remove node</button>}
      </div>
      <div className="fields" hidden={tab !== 'debug'}>
        <JsonArea label="Sample input" value={debugInput} onChange={setDebugInput} onValidity={setValidInput} />
        <button className="button primary" onClick={() => void test()} disabled={running || !enabled || !validInput || configValid.length > 0}>
          <FlaskConical size={15} /> {running ? 'Running…' : 'Test node'}
        </button>
        {error && <div className="notice error-text">{error}</div>}
        {events.length > 0 && <EventList events={events} />}
      </div>
    </div>
  </>
}

function PredicateFields({ value, enabled, onChange, onValidity }: { value: Json; enabled: boolean; onChange: (value: Json) => void; onValidity: (valid: boolean) => void }) {
  const predicate = value && typeof value === 'object' && !Array.isArray(value) ? value : {}
  const op = String(predicate.op ?? 'exists')
  return <>
    <label className="field"><span>Condition</span><select value={op} disabled={!enabled} onChange={(e) => {
      onChange({ ...predicate, op: e.target.value, value: predicate.value ?? null }); onValidity(true)
    }}>
      <option value="exists">Exists</option><option value="equals">Equals</option><option value="non_empty_string">Non-empty string</option>
    </select></label>
    <label className="field"><span>JSON Pointer</span><input value={String(predicate.path ?? '')} placeholder="/order/id"
      disabled={!enabled} onChange={(e) => onChange({ ...predicate, path: e.target.value })} /></label>
    {op === 'equals' && <JsonArea label="Expected value" value={predicate.value ?? null} readOnly={!enabled} rows={3}
      onChange={(value) => onChange({ ...predicate, value })} onValidity={onValidity} />}
  </>
}

function NumberField({ label, value, min, max, disabled, onChange }: { label: string; value: number; min: number; max: number; disabled: boolean; onChange: (value: number) => void }) {
  return <label className="field"><span>{label}</span><input type="number" min={min} max={max} step={1}
    value={Number.isNaN(value) ? '' : value} disabled={disabled} onChange={(e) => onChange(e.target.valueAsNumber)} /></label>
}

export function EventList({ events, nodes = [] }: { events: NodeEvent[]; nodes?: WorkflowNode[] }) {
  return <div className="event-list">
    {events.map((event, index) => <details key={event.node_id + '-' + index} open={events.length <= 2 || undefined}>
      <summary><span className={'dot ' + event.status} /><strong>{nodes.find((node) => node.id === event.node_id)?.label ?? event.node_id}</strong>
        <span className="event-status">{event.status}{event.attempt ? ' · ' + event.attempt : ''}</span></summary>
      {event.error && <div className="notice error-text">{event.error}</div>}
      {event.port && <small className="muted event-data-title">Output port · {event.port}</small>}
      {event.status === 'running' && <><small className="muted event-data-title">Input</small><pre>{pretty(event.input)}</pre></>}
      {event.status === 'succeeded' && <><small className="muted event-data-title">Output</small><pre>{pretty(event.output)}</pre></>}
      {['skipped', 'cancelled'].includes(event.status) && <p className="muted event-data-title">No data recorded.</p>}
    </details>)}
  </div>
}
