import assert from 'node:assert/strict'
import { createHmac } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { setTimeout as pause } from 'node:timers/promises'

const origin = process.env.RELAY_BASE_URL ?? 'http://127.0.0.1:8080'
const bootstrap = process.env.RELAY_OWNER_TOKEN
if (!bootstrap) throw new Error('Set RELAY_OWNER_TOKEN before running the smoke test')

async function request(path, status, { method = 'GET', input, token = bootstrap, headers = {} } = {}) {
  const response = await fetch(origin + path, { method, body: input === undefined ? undefined : JSON.stringify(input),
    headers: { ...(token ? { Authorization: 'Bearer ' + token } : {}),
      ...(input === undefined ? {} : { 'Content-Type': 'application/json' }), ...headers } })
  const text = await response.text()
  assert.equal(response.status, status, method + ' ' + path + ' ' + (response.ok ? '' : text))
  if (!text) return undefined
  return response.headers.get('content-type')?.startsWith('application/json') ? JSON.parse(text) : text
}

const member = (token, role) => request('/api/members', 201, { token, method: 'POST', input: { role, name: 'Sample ' + role } })
const workspace = (name) => request('/api/workspaces', 201, { method: 'POST', input: { name } })
const node = (id, kind, config) => ({ id, kind, config, label: id })
const edge = (from, to, port = 'out') => ({ from, to, port })
const create = (input, token) => request('/api/workflows', 201, { method: 'POST', token, input })
const integration = (input, token) => request('/api/integrations', 201, { method: 'POST', token, input })
async function getRun(id, token, accept, attempts = 80) {
  for (let attempt = 0; attempt < attempts; attempt++) {
    const detail = await request('/api/runs/' + id, 200, { token })
    if (accept(detail)) return detail
    await pause(200)
  }
  throw new Error('The run did not reach the expected state')
}

await request('/health', 200, { token: null })
await request('/api/me', 401, { token: null })
const { token: owner } = await workspace('Smoke test')
const { token: outside } = await workspace('Separate workspace')
const { token: viewer, id: viewerId } = await member(owner, 'viewer')
const { token: editor } = await member(owner, 'editor')
await request('/api/members', 403, { token: editor })
const definition = JSON.parse(await readFile(new URL('../examples/order-notification.json', import.meta.url), 'utf8'))
const fakeTelegram = await integration({ kind: 'telegram', name: 'Sample Telegram',
  credentials: { bot_token: '12345:' + 'a'.repeat(32), chat_id: '-1234' } }, owner)
assert.deepEqual(Object.keys(fakeTelegram).sort(), ['created_at', 'id', 'kind', 'name'])
definition.graph.nodes.find(({ id }) => id === 'send').config.integration_id = fakeTelegram.id
const withTelegram = await create(definition, editor)
await request('/api/integrations/' + fakeTelegram.id, 409, { token: owner, method: 'DELETE' })
await request('/api/workflows', 400, { token: outside, method: 'POST', input: definition })

const hook = await request('/api/workflows/' + withTelegram.id + '/webhook', 200, { method: 'POST', token: owner })
await request(hook.path, 401, { method: 'POST', token: null, input: { order: {} } })

function signed(input, key, timestamp = String(Math.floor(Date.now() / 1000))) {
  const hex = createHmac('sha256', key).update(timestamp + '.' + JSON.stringify(input)).digest('hex')
  return { method: 'POST', token: null, input, headers: { 'X-Relay-Timestamp': timestamp, 'X-Relay-Signature': 'sha256=' + hex } }
}
await request(hook.path, 401, signed({ order: {} }, hook.secret, '1'))
await request(hook.path, 413, signed({ order: { id: 'x'.repeat(132000) } }, hook.secret))
const invalid = signed({ order: { id: '' } }, hook.secret)
const rejected = await request(hook.path, 202, invalid)
await request(hook.path, 409, invalid)
const rejection = await getRun(rejected.id, owner, ({ run }) => run.status === 'succeeded')
assert.ok(rejection.events.some((event) => event.node_id === 'send' && event.status === 'skipped'))

// Проверяем положительную ветку без отправки сообщения в чужой чат.
const localOrder = structuredClone(definition)
localOrder.name = 'Order webhook test'
const sendIndex = localOrder.graph.nodes.findIndex(({ id }) => id === 'send')
localOrder.graph.nodes[sendIndex] = node('send', 'transform', { template: { delivered_to_test_sink: { $path: '/text' } } })
const local = await create(localOrder, owner)
const localHook = await request('/api/workflows/' + local.id + '/webhook', 200, { method: 'POST', token: owner })
const payload = JSON.parse(await readFile(new URL('../examples/order-payload.json', import.meta.url), 'utf8'))
const accepted = await request(localHook.path, 202, signed(payload, localHook.secret))
await request('/api/runs/' + accepted.id, 404, { token: outside })
const result = await getRun(accepted.id, viewer, ({ run }) => run.status === 'succeeded')
assert.deepEqual(result.events.find((event) => event.node_id === 'send' && event.output)?.output,
  { delivered_to_test_sink: 'New order 00042' })
assert.equal(result.run.source, 'webhook')

const manual = { name: 'Initial version', graph: { nodes: [node('root', 'manual'),
  node('pause', 'delay', { ms: 6000 })], edges: [edge('root', 'pause')] } }
const workflow = await create(manual, editor)
await request('/api/workflows/' + workflow.id, 404, { token: outside })
await request('/api/workflows', 403, { method: 'POST', token: viewer, input: manual })
await request('/api/workflows/' + workflow.id + '/runs', 403, { method: 'POST', token: viewer, input: {} })
const run = await request('/api/workflows/' + workflow.id + '/runs', 202,
  { method: 'POST', token: editor, input: { api_key: 'DUMMY_VALUE', sample: 123 } })
await getRun(run.id, owner, ({ events }) => events.some((event) => event.node_id === 'pause' && event.status === 'running'))
const second = await request('/api/workflows/' + workflow.id, 200, { method: 'PUT', token: editor,
  input: { ...manual, name: 'Second version', version: workflow.version } })
assert.equal(second.version, 2)
await request('/api/workflows/' + workflow.id, 409, { method: 'PUT', token: editor, input: { ...manual, version: 1 } })
await request('/api/runs/' + run.id + '/cancel', 204, { method: 'POST', token: editor })
const stopped = await getRun(run.id, owner, ({ run }) => run.status === 'cancelled')
assert.equal(stopped.run.version, 1)
assert.equal(stopped.run.workflow_name, manual.name)
assert.ok(stopped.events.some((event) => event.node_id === 'pause' && event.status === 'cancelled'))
assert.ok(stopped.events.some((event) => event.input?.api_key === '[masked]'))
assert.ok(!JSON.stringify(stopped).includes('DUMMY_VALUE'))

const debug = await request('/api/debug', 200, { method: 'POST', token: editor,
  input: { node: node('format', 'transform', { template: { greeting: 'Hi {{ /name }}' } }), input: { name: 'Relay' } } })
assert.deepEqual(debug.events.at(-1).output, { greeting: 'Hi Relay' })
const masked = await request('/api/debug', 200, { method: 'POST', token: editor,
  input: { node: node('mask', 'transform', { template: { info: 'key {{ /api_key }}' } }),
    input: { api_key: 'DUMMY_TRANSFORM_VALUE' } } })
assert.deepEqual(masked.events.at(-1).output, { info: 'key [masked]' })
await request('/api/members/' + viewerId, 204, { token: owner, method: 'DELETE' })
await request('/api/me', 401, { token: viewer })
console.log('API: roles, tenant isolation, encrypted integration boundary, signed webhook, replay, version history, cancellation, debug')

const scheduled = await create({ name: 'Interval test',
  graph: { nodes: [node('time', 'schedule', { seconds: 30 })], edges: [] } }, owner)
for (let i = 0; i < 45; i++) {
  const runs = await request('/api/runs?workflow=' + scheduled.id, 200, { token: owner })
  if (runs.length) {
    const run = await getRun(runs[0].id, owner, ({ run }) => run.status === 'succeeded')
    assert.equal(run.run.source, 'schedule')
    assert.ok(run.events.some((event) => event.output?.scheduled_at))
    console.log('API: scheduled run')
    break
  }
  if (i === 44) throw new Error('Scheduled run was not created')
  await pause(1000)
}
