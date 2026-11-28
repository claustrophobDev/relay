import type { Json } from './model'

export type Api = <T>(path: string, method?: string, body?: Json | object) => Promise<T>

export function client(token: string): Api {
  return async function request<T>(path: string, method = 'GET', body?: Json | object): Promise<T> {
    const response = await fetch(path, {
      method,
      headers: { Authorization: 'Bearer ' + token, ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}) },
      body: body === undefined ? undefined : JSON.stringify(body),
      cache: 'no-store',
    })
    if (!response.ok) {
      const text = await response.text()
      let message = text
      try { message = (JSON.parse(text) as { error?: string }).error ?? text } catch { /* Ошибка может прийти от прокси обычным текстом. */ }
      throw new Error(message && !message.trim().startsWith('<') ? message : 'Request failed (' + response.status + ')')
    }
    if (response.status === 204) return undefined as T
    return response.json() as Promise<T>
  }
}
