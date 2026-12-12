import { File as NodeFile } from 'node:buffer'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { toast } from 'sonner'
import { AttachmentsSection } from '../attachments-section'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const notes = {
  id: 'a1',
  spec_id: 's1',
  filename: 'notes.md',
  mime_type: 'text/markdown',
  size_bytes: 2048,
  created_at: '2026-12-11T09:00:00Z',
}

/** jsdom's FormData is not accepted by Node's fetch; see api-client-formdata.test.ts. */
async function useNodeFormData() {
  const parsed = await new Response('a=b', {
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
  }).formData()
  vi.stubGlobal('FormData', Object.getPrototypeOf(parsed).constructor)
}

/** Registers a POST handler that records whether an upload reached the network. */
function trackPosts() {
  const state = { called: false }
  server.use(
    http.post('*/api/specs/:id/attachments', () => {
      state.called = true
      return HttpResponse.json([], { status: 201 })
    }),
  )
  return state
}

describe('AttachmentsSection', () => {
  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    server.use(http.get('*/api/specs/s1/attachments', () => HttpResponse.json([notes])))
  })
  afterEach(() => vi.unstubAllGlobals())

  it('lists attachments with name and size', async () => {
    renderWithProviders(<AttachmentsSection specId="s1" />)
    expect(await screen.findByText('notes.md')).toBeInTheDocument()
    expect(screen.getByText('2.0 KB')).toBeInTheDocument()
  })

  it('rejects an oversized file with a toast and sends no request', async () => {
    const posts = trackPosts()
    const user = userEvent.setup({ applyAccept: false })
    renderWithProviders(<AttachmentsSection specId="s1" />)
    await screen.findByText('notes.md')

    const big = new File(['x'], 'big.png', { type: 'image/png' })
    Object.defineProperty(big, 'size', { value: 11 * 1024 * 1024 })
    await user.upload(screen.getByLabelText(/add files/i), big)

    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('big.png: larger than 10 MB'))
    await new Promise((r) => setTimeout(r, 50))
    expect(posts.called).toBe(false)
  })

  it('rejects a file with a disallowed extension', async () => {
    const posts = trackPosts()
    const user = userEvent.setup({ applyAccept: false })
    renderWithProviders(<AttachmentsSection specId="s1" />)
    await screen.findByText('notes.md')

    await user.upload(screen.getByLabelText(/add files/i), new File(['x'], 'run.exe'))
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('run.exe: file type not allowed'))
    await new Promise((r) => setTimeout(r, 50))
    expect(posts.called).toBe(false)
  })

  it('uploads an allowed file as multipart', async () => {
    let names: string[] = []
    server.use(
      http.post('*/api/specs/s1/attachments', async ({ request }) => {
        const raw = await request.text()
        names = [...raw.matchAll(/name="file"; filename="([^"]+)"/g)].map((m) => m[1])
        return HttpResponse.json([notes], { status: 201 })
      }),
    )
    await useNodeFormData()
    const user = userEvent.setup()
    renderWithProviders(<AttachmentsSection specId="s1" />)
    await screen.findByText('notes.md')

    await user.upload(
      screen.getByLabelText(/add files/i),
      new NodeFile(['hi'], 'notes.md') as unknown as File,
    )
    await waitFor(() => expect(names).toEqual(['notes.md']))
  })

  it('deletes an attachment', async () => {
    let deleted = false
    server.use(
      http.delete('*/api/specs/s1/attachments/a1', () => {
        deleted = true
        return new HttpResponse(null, { status: 204 })
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<AttachmentsSection specId="s1" />)
    await user.click(await screen.findByRole('button', { name: 'Remove notes.md' }))
    await waitFor(() => expect(deleted).toBe(true))
  })

  it('disables controls when disabled', async () => {
    renderWithProviders(<AttachmentsSection specId="s1" disabled />)
    expect(await screen.findByRole('button', { name: 'Remove notes.md' })).toBeDisabled()
    expect(screen.getByLabelText(/add files/i)).toBeDisabled()
  })
})
