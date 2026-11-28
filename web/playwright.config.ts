import { defineConfig } from '@playwright/test'

const externalUrl = process.env.RELAY_WEB_URL

export default defineConfig({
  testDir: './tests',
  workers: 1,
  timeout: 45_000,
  reporter: 'line',
  use: {
    baseURL: externalUrl || 'http://127.0.0.1:4173',
    viewport: { width: 1440, height: 900 },
    channel: process.env.PLAYWRIGHT_CHANNEL,
    trace: 'retain-on-failure',
  },
  webServer: externalUrl ? undefined : {
    command: 'npm run dev -- --host 127.0.0.1 --port 4173 --strictPort',
    url: 'http://127.0.0.1:4173',
    cwd: import.meta.dirname,
  },
})
