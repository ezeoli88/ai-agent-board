import { File as NodeFile } from 'node:buffer'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { specsApi } from '@/lib/api-client'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { server } from '@/test/msw-server'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { toast } from 'sonner'
import type { Spec, SpecAttachment } from '../../../types'
import { InputWithAttachments } from '../input-with-attachments'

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

/** The input around which the component is built. */
function Input({ isStarting = false, ...spec }: Partial<Spec> & { isStarting?: boolean }) {
  return (
    <InputWithAttachments spec={createMockSpec({ id: 's1', status: 'ready', ...spec })} isStarting={isStarting}>
      <textarea aria-label="Answer" />
    </InputWithAttachments>
  )
}

/** The browser's file picker. Hidden: the user and the screen reader get the button. */
const filePicker = () => document.querySelector<HTMLInputElement>('input[type="file"]')!
const addFiles = () => screen.getByRole('button', { name: 'Add files' })
const newFilesHint = () =>
  screen.queryByText('The agent has not read the new files yet. Send a message so it reads them.')

/** Picks a file. Its upload ends when the returned function is called. */
async function startUpload() {
  let finish = () => {}
  vi.spyOn(specsApi, 'uploadAttachments').mockReturnValue(
    new Promise<SpecAttachment[]>((resolve) => (finish = () => resolve([notes]))),
  )
  await userEvent.upload(filePicker(), new File(['hi'], 'notes.md'))
  await screen.findByText('Uploading…')
  return () => finish()
}

describe('InputWithAttachments', () => {
  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    server.use(http.get('*/api/specs/s1/attachments', () => HttpResponse.json([notes])))
  })
  afterEach(() => vi.unstubAllGlobals())

  it('lists the attached files above the input, with the full name and the size', async () => {
    renderWithProviders(<Input />)
    const list = await screen.findByRole('list', { name: 'Attached files' })
    expect(within(list).getByText('notes.md')).toHaveAttribute('title', 'notes.md')
    expect(within(list).getByText('2.0 KB')).toBeInTheDocument()
    expect(list.compareDocumentPosition(screen.getByRole('textbox'))).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
  })

  it('has no list without files', async () => {
    server.use(http.get('*/api/specs/s1/attachments', () => HttpResponse.json([])))
    const { queryClient } = renderWithProviders(<Input />)
    await waitFor(() => expect(queryClient.isFetching()).toBe(0))
    expect(screen.queryByRole('list')).not.toBeInTheDocument()
    expect(addFiles()).toBeEnabled()
  })

  it('opens the file picker from the button next to the input', async () => {
    const user = userEvent.setup()
    renderWithProviders(<Input />)
    const click = vi.spyOn(filePicker(), 'click')
    expect(addFiles()).toHaveAttribute('title', 'Add files')
    await user.click(addFiles())
    expect(click).toHaveBeenCalledOnce()
  })

  it('rejects an oversized file with a toast and sends no request', async () => {
    const posts = trackPosts()
    const user = userEvent.setup({ applyAccept: false })
    renderWithProviders(<Input />)
    await screen.findByText('notes.md')

    const big = new File(['x'], 'big.png', { type: 'image/png' })
    Object.defineProperty(big, 'size', { value: 11 * 1024 * 1024 })
    await user.upload(filePicker(), big)

    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('big.png: larger than 10 MB'))
    await new Promise((r) => setTimeout(r, 50))
    expect(posts.called).toBe(false)
  })

  it('rejects a file with a disallowed extension', async () => {
    const posts = trackPosts()
    const user = userEvent.setup({ applyAccept: false })
    renderWithProviders(<Input />)
    await screen.findByText('notes.md')

    await user.upload(filePicker(), new File(['x'], 'run.exe'))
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
    renderWithProviders(<Input />)
    await screen.findByText('notes.md')

    await user.upload(
      filePicker(),
      new NodeFile(['hi'], 'notes.md') as unknown as File,
    )
    await waitFor(() => expect(names).toEqual(['notes.md']))
  })

  it('says that it is uploading, then that the agent has not read the new file yet', async () => {
    const added = { ...notes, id: 'a2', filename: 'new.md' }
    let files = [notes]
    let finishUpload = () => {}
    const uploaded = new Promise<void>((resolve) => (finishUpload = resolve))
    server.use(
      http.get('*/api/specs/s1/attachments', () => HttpResponse.json(files)),
      http.post('*/api/specs/s1/attachments', async () => {
        await uploaded
        files = [notes, added]
        return HttpResponse.json([added], { status: 201 })
      }),
      http.delete('*/api/specs/s1/attachments/a2', () => {
        files = [notes]
        return new HttpResponse(null, { status: 204 })
      }),
    )
    await useNodeFormData()
    const user = userEvent.setup()
    renderWithProviders(<Input />)
    await screen.findByText('notes.md')
    // The agent read this one in an earlier run, as far as this screen knows.
    expect(newFilesHint()).not.toBeInTheDocument()

    await user.upload(filePicker(), new NodeFile(['hi'], 'new.md') as unknown as File)
    expect(await screen.findByText('Uploading…')).toBeInTheDocument()
    expect(addFiles()).toBeDisabled()

    finishUpload()
    expect(await screen.findByText('new.md')).toBeInTheDocument()
    await waitFor(() => expect(newFilesHint()).toBeInTheDocument())
    expect(screen.queryByText('Uploading…')).not.toBeInTheDocument()
    expect(addFiles()).toBeEnabled()

    await user.click(screen.getByRole('button', { name: 'Remove new.md' }))
    await waitFor(() => expect(newFilesHint()).not.toBeInTheDocument())
  })

  it('drops that hint when a run starts after the upload, which reads the files', async () => {
    const { rerender } = renderWithProviders(<Input />)
    const finishUpload = await startUpload()
    finishUpload()
    await waitFor(() => expect(newFilesHint()).toBeInTheDocument())

    rerender(<Input status="generating" />)
    expect(newFilesHint()).not.toBeInTheDocument()
    rerender(<Input />)
    expect(newFilesHint()).not.toBeInTheDocument()
  })

  // Nothing here starts a run during an upload, but another window can.
  it('keeps that hint after a run that started before the upload ended', async () => {
    const { rerender } = renderWithProviders(<Input />)
    const finishUpload = await startUpload()
    rerender(<Input status="generating" />)
    finishUpload()
    await waitFor(() => expect(screen.queryByText('Uploading…')).not.toBeInTheDocument())
    // There is nothing to do about it until the run ends.
    expect(newFilesHint()).not.toBeInTheDocument()

    rerender(<Input />)
    expect(newFilesHint()).toBeInTheDocument()
    rerender(<Input status="generating" />)
    rerender(<Input />)
    expect(newFilesHint()).not.toBeInTheDocument()
  })

  // Confirming starts the run that writes the spec, and it gets no files.
  it.each<Spec['status']>(['ready', 'failed', 'cancelled'])(
    'says that the message goes before confirming when there is a brief to confirm (%s)',
    async (status) => {
      renderWithProviders(<Input status={status} brief="# Brief" brief_state={createBriefState()} />)
      const finishUpload = await startUpload()
      finishUpload()
      expect(
        await screen.findByText(
          'The agent has not read the new files yet. Send a message so it reads them before you confirm the brief.',
        ),
      ).toBeInTheDocument()
    },
  )

  // The user can open another spec and come back while a file uploads.
  it('still says that it is uploading when it is shown again', async () => {
    const { rerender } = renderWithProviders(<Input />)
    const finishUpload = await startUpload()
    rerender(<p>Another spec</p>)
    rerender(<Input />)
    expect(screen.getByText('Uploading…')).toBeInTheDocument()
    expect(addFiles()).toBeDisabled()

    finishUpload()
    await waitFor(() => expect(addFiles()).toBeEnabled())
  })

  it('does not wait for the upload of another spec', async () => {
    server.use(http.get('*/api/specs/s2/attachments', () => HttpResponse.json([])))
    const { rerender } = renderWithProviders(<Input />)
    await startUpload()
    rerender(<Input key="s2" id="s2" />)
    expect(screen.queryByText('Uploading…')).not.toBeInTheDocument()
    expect(addFiles()).toBeEnabled()
  })

  it('shows the server message in a toast when an upload fails', async () => {
    server.use(
      http.post('*/api/specs/s1/attachments', () => HttpResponse.json({ message: 'Disk full' }, { status: 500 })),
    )
    await useNodeFormData()
    const user = userEvent.setup()
    renderWithProviders(<Input />)
    await user.upload(filePicker(), new NodeFile(['hi'], 'notes.md') as unknown as File)
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Disk full'))
    expect(newFilesHint()).not.toBeInTheDocument()
    // The same file can be picked again.
    expect(filePicker().value).toBe('')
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
    renderWithProviders(<Input />)
    await user.click(await screen.findByRole('button', { name: 'Remove notes.md' }))
    await waitFor(() => expect(deleted).toBe(true))
  })

  it.each([
    ['while the agent runs', { status: 'generating' as const }],
    ['while a run is being started', { isStarting: true }],
  ])('disables its controls %s', async (_, props) => {
    renderWithProviders(<Input {...props} />)
    expect(await screen.findByRole('button', { name: 'Remove notes.md' })).toBeDisabled()
    expect(addFiles()).toBeDisabled()
    expect(filePicker()).toBeDisabled()
  })
})
