import { createHmac } from 'node:crypto'
import { readFile } from 'node:fs/promises'

const [url, input] = process.argv.slice(2)
const key = process.env.RELAY_WEBHOOK_KEY
if (!url || !input || !key) {
  console.error('Set RELAY_WEBHOOK_KEY and run: node scripts/send-webhook.mjs <url> <payload.json>')
  process.exit(2)
}
const endpoint = new URL(url)
if (!['http:', 'https:'].includes(endpoint.protocol) || !/^\/hooks\/[0-9a-f-]{36}$/i.test(endpoint.pathname)) {
  throw new Error('Expected a Relay webhook endpoint')
}
const body = await readFile(input)
const timestamp = String(Math.floor(Date.now() / 1000))
const signature = createHmac('sha256', key).update(timestamp + '.').update(body).digest('hex')
const response = await fetch(endpoint, {
  method: 'POST',
  redirect: 'error',
  body,
  headers: { 'Content-Type': 'application/json', 'X-Relay-Timestamp': timestamp, 'X-Relay-Signature': 'sha256=' + signature },
})
console.log(response.status, await response.text())
if (!response.ok) process.exitCode = 1
