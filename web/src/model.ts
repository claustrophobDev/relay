import {
  Braces, Clock3, Filter, GitBranch, Globe2, Layers3, Mail,
  MessageSquare, MousePointer2, Radio, Send, Timer,
} from 'lucide-react'

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }
export type Port = 'out' | 'true' | 'false'
export type IntegrationKind = 'telegram' | 'discord' | 'email'

export const nodeTypes = {
  manual: { name: 'Manual trigger', icon: MousePointer2, group: 'Triggers', tone: 'purple', summary: 'Run on demand' },
  webhook: { name: 'Webhook', icon: Radio, group: 'Triggers', tone: 'purple', summary: 'Signed HTTP event' },
  schedule: { name: 'Schedule', icon: Clock3, group: 'Triggers', tone: 'purple', summary: 'Run on an interval' },
  if: { name: 'If / Else', icon: GitBranch, group: 'Logic', tone: 'amber', summary: 'Branch on a condition' },
  transform: { name: 'Transform JSON', icon: Braces, group: 'Logic', tone: 'blue', summary: 'Build a new payload' },
  filter: { name: 'Filter', icon: Filter, group: 'Logic', tone: 'amber', summary: 'Keep matching items' },
  collect: { name: 'Collect', icon: Layers3, group: 'Logic', tone: 'blue', summary: 'Join outputs in an array' },
  delay: { name: 'Delay', icon: Timer, group: 'Logic', tone: 'amber', summary: 'Wait before continuing' },
  http: { name: 'HTTP request', icon: Globe2, group: 'Actions', tone: 'green', summary: 'Call a public HTTP API' },
  telegram: { name: 'Telegram', icon: Send, group: 'Actions', tone: 'green', summary: 'Send a bot message' },
  discord: { name: 'Discord', icon: MessageSquare, group: 'Actions', tone: 'green', summary: 'Post to a webhook' },
  email: { name: 'Email', icon: Mail, group: 'Actions', tone: 'green', summary: 'Send via Resend' },
} as const

export type NodeKind = keyof typeof nodeTypes
export type WorkflowNode = {
  id: string
  label: string
  kind: NodeKind
  config?: Record<string, Json>
  x: number
  y: number
  timeout_ms: number
  retries: number
}
export type GraphEdge = { from: string; to: string; port: Port }
export type Graph = { nodes: WorkflowNode[]; edges: GraphEdge[] }
export type WorkflowSummary = { id: string; name: string; version: number; updated_at: string; webhook_configured: boolean }
export type Workflow = { id?: string; name: string; version?: number; graph: Graph; webhook_configured?: boolean }
export type Integration = { id: string; name: string; kind: IntegrationKind; created_at: string }
export type Member = { id: string; workspace_id: string; name: string; role: 'owner' | 'editor' | 'viewer' }
export type Identity = { member: Member; workspace_name: string }
export type Run = {
  id: string; workflow_id: string; workflow_name: string; version: number;
  source: string; status: string; created_at: string; finished_at: string | null;
  started_at: string | null; error: string | null; cancel_requested: boolean;
}
export type NodeEvent = {
  node_id: string; status: string; attempt: number; at?: string;
  input: Json; output: Json; error: string | null; port: Port | null;
}
export type RunDetail = { run: Run; events: NodeEvent[]; graph: Graph }
export const isTrigger = (kind: NodeKind) => nodeTypes[kind].group === 'Triggers'
export const edgeId = (edge: GraphEdge) => [edge.from, edge.port, edge.to].join('.')

export function defaultConfig(kind: NodeKind): Record<string, Json> | undefined {
  switch (kind) {
    case 'manual': case 'webhook': case 'collect': return
    case 'schedule': return { seconds: 300 }
    case 'if': case 'filter': return { predicate: { op: 'exists', path: '/id' } }
    case 'transform': return { template: { value: { $path: '' } } }
    case 'delay': return { ms: 1000 }
    case 'http': return { method: 'GET', url: 'https://example.org', body: null }
    case 'email': return { integration_id: '', to: '', subject: '', message: '' }
    default: return { integration_id: '', message: { $path: '/text' } }
  }
}

export function newNode(kind: NodeKind, x: number, y: number): WorkflowNode {
  return { id: crypto.randomUUID(), kind, label: nodeTypes[kind].name,
    x, y, timeout_ms: 10000, retries: 0, config: defaultConfig(kind) }
}

export function newWorkflow(): Workflow {
  return { name: 'Untitled workflow', graph: { nodes: [newNode('manual', 120, 110)], edges: [] } }
}

export function demoWorkflow(integrations: Integration[]): Workflow {
  const make = (kind: NodeKind, id: string, label: string, x: number, y: number, config?: Record<string, Json>) => ({
    ...newNode(kind, x, y), id, label, config,
  })
  return {
    name: 'Order notifications',
    graph: {
      nodes: [
        make('webhook', 'webhook', 'Order received', 30, 100),
        make('if', 'check', 'Validate order ID', 280, 100, { predicate: { op: 'non_empty_string', path: '/order/id' } }),
        make('transform', 'format', 'Format message', 530, 100, { template: { text: 'New order {{ /order/id }}' } }),
        make('telegram', 'send', 'Notify Telegram', 780, 100, { integration_id: integrations.find((item) => item.kind === 'telegram')?.id ?? '', message: { $path: '/text' } }),
        make('transform', 'reject', 'Ignore invalid order', 530, 280, { template: { accepted: false } }),
      ],
      edges: [
        { from: 'webhook', port: 'out', to: 'check' },
        { from: 'check', port: 'true', to: 'format' },
        { from: 'format', port: 'out', to: 'send' },
        { from: 'check', port: 'false', to: 'reject' },
      ],
    },
  }
}

export function pretty(value: Json) {
  return JSON.stringify(value, null, 2)
}

export function date(value: string) {
  return new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(value))
}
