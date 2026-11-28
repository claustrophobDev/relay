import { randomBytes } from 'node:crypto'
import { writeFileSync } from 'node:fs'

try {
  writeFileSync(new URL('../.env', import.meta.url), [
    'POSTGRES_PASSWORD=' + randomBytes(24).toString('hex'),
    'RELAY_MASTER_KEY=' + randomBytes(32).toString('base64'),
    'RELAY_OWNER_TOKEN=' + randomBytes(32).toString('base64url'),
    'RELAY_PORT=8080',
    '',
  ].join('\n'), { flag: 'wx', mode: 0o600 })
  console.log('Created .env')
} catch (error) {
  if (error.code !== 'EEXIST') throw error
  console.log('.env already exists')
}
