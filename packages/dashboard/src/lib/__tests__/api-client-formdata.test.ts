import { File as NodeFile } from 'node:buffer'
import { describe, it, expect, afterEach, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { specsApi } from '../api-client'

/**
 * jsdom's FormData/File are not accepted by Node's fetch (undici), so the multipart
 * test swaps in Node's own FormData (recovered from a parsed Response) and File.
 */
async function useNodeFormData() {
  const parsed = await new Response('a=b', {
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
  }).formData()
  vi.stubGlobal('FormData', Object.getPrototypeOf(parsed).constructor)
}

describe('api client multipart support', () => {
  afterEach(() => {
    sessionStorage.removeItem('agent-board-auth-token')
    vi.unstubAllGlobals()
  })

  it('posts FormData without a JSON content type and keeps the auth header', async () => {
    let ct: string | null = 'unset'
    let auth: string | null = null
    let names: string[] = []
    server.use(
      http.post('*/api/specs/s1/attachments', async ({ request }) => {
        ct = request.headers.get('content-type')
        auth = request.headers.get('authorization')
        // request.formData() cannot parse files under jsdom's File global, so read the raw parts
        const raw = await request.text()
        names = [...raw.matchAll(/name="file"; filename="([^"]+)"/g)].map((m) => m[1])
        return HttpResponse.json([], { status: 201 })
      }),
    )
    sessionStorage.setItem('agent-board-auth-token', 'tok')
    await useNodeFormData()
    await specsApi.uploadAttachments('s1', [
      new NodeFile(['a'], 'a.md') as unknown as File,
      new NodeFile(['b'], 'b.png') as unknown as File,
    ])
    expect(ct).toMatch(/^multipart\/form-data; boundary=/)
    expect(auth).toBe('Bearer tok')
    expect(names).toEqual(['a.md', 'b.png'])
  })

  it('still sends JSON bodies as JSON', async () => {
    let ct: string | null = null
    let body: unknown = null
    server.use(
      http.post('*/api/specs/s1/confirm-brief', async ({ request }) => {
        ct = request.headers.get('content-type')
        body = await request.json()
        return HttpResponse.json({})
      }),
    )
    await specsApi.confirmBrief('s1', '# B')
    expect(ct).toBe('application/json')
    expect(body).toEqual({ brief: '# B' })
  })
})
