import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { useSpec } from '../../../hooks/use-spec'
import { useSpecs } from '../../../hooks/use-specs'
import { useTextEdit } from '../../../hooks/use-text-edit'
import type { Spec } from '../../../types'
import { BriefReview as Review } from '../brief-review'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

/** The review with its edit, which lives in the stage around it. */
function BriefReview({ spec }: { spec: Spec }) {
  const edit = useTextEdit(spec.brief ?? '')
  return <Review spec={spec} edit={edit} />
}

function captureConfirm() {
  const bodies: unknown[] = []
  server.use(
    http.post('*/api/specs/spec-1/confirm-brief', async ({ request }) => {
      bodies.push(await request.json())
      return HttpResponse.json(createMockSpec())
    }),
  )
  return bodies
}

const spec = createMockSpec({ status: 'ready', brief: '# Brief\n\nBuild it', brief_state: createBriefState() })

describe('BriefReview', () => {
  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    vi.mocked(toast.success).mockClear()
  })

  /** The part that scrolls. */
  const briefText = () => screen.getByRole('region', { name: 'Proposed brief' })

  it('renders the brief as Markdown', () => {
    renderWithProviders(<BriefReview spec={spec} />)
    expect(screen.getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
  })

  it('keeps the title, what to do next and the actions out of the part that scrolls', () => {
    renderWithProviders(<BriefReview spec={spec} />)
    expect(briefText()).toContainElement(screen.getByRole('heading', { name: 'Brief' }))
    for (const fixed of [
      screen.getByRole('heading', { name: 'Proposed brief' }),
      screen.getByText('This is the brief, not the spec yet. Confirm it to write the spec.'),
      screen.getByRole('button', { name: 'Edit' }),
      screen.getByRole('button', { name: 'Confirm and write spec' }),
    ]) {
      expect(briefText()).not.toContainElement(fixed)
      expect(fixed.compareDocumentPosition(briefText())).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
    }
  })

  it('keeps the security warnings out of the part that scrolls', () => {
    const finding = { file: 'notes.md', kind: 'api_key', excerpt: 'sk-live-abc…', action: 'redact' }
    renderWithProviders(
      <BriefReview spec={{ ...spec, brief_state: { ...createBriefState(), security_findings: [finding] } }} />,
    )
    expect(screen.getByRole('heading', { name: 'Security warnings' })).toBeInTheDocument()
    expect(briefText()).not.toContainElement(screen.getByText('notes.md'))
  })

  it.each([
    ['failed', 'The agent run failed, so your last change is not in this brief. Retry it in the chat.'],
    ['cancelled', 'The agent was stopped, so your last change is not in this brief. Retry it in the chat.'],
  ] as const)('says that the last change was not made when that run is %s', (status, text) => {
    const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
    expect(screen.queryByText(/your last change is not in this brief/)).not.toBeInTheDocument()

    rerender(<BriefReview spec={{ ...spec, status }} />)
    expect(briefText()).not.toContainElement(screen.getByText(text))
    expect(screen.getByRole('button', { name: 'Confirm and write spec' })).toBeEnabled()

    rerender(<BriefReview spec={{ ...spec, status: 'generating' }} />)
    expect(screen.queryByText(text)).not.toBeInTheDocument()
  })

  // The user took a generated spec back to its brief: this is the only place to read it.
  it('has the previous spec after the brief, collapsed', async () => {
    const user = userEvent.setup()
    renderWithProviders(<BriefReview spec={{ ...spec, draft_spec: '# Draft', final_spec: '# My spec' }} />)
    const toggle = screen.getByRole('button', { name: 'Previous spec' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(briefText()).toContainElement(toggle)
    expect(screen.getByRole('heading', { name: 'Brief' }).compareDocumentPosition(toggle)).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    )

    await user.click(toggle)
    expect(screen.getByRole('heading', { name: 'My spec' })).toBeInTheDocument()
  })

  it('stays where the user is reading until a new brief arrives, which starts at its top', () => {
    const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
    briefText().scrollTop = 300

    // The user asks for changes, and that run fails: the brief is still the same.
    rerender(<BriefReview spec={{ ...spec, status: 'generating' }} />)
    rerender(<BriefReview spec={{ ...spec, status: 'failed' }} />)
    expect(briefText().scrollTop).toBe(300)

    rerender(<BriefReview spec={{ ...spec, brief: '# Second brief' }} />)
    expect(briefText().scrollTop).toBe(0)
  })

  it('confirms without edits by posting a null brief', async () => {
    const bodies = captureConfirm()
    const user = userEvent.setup()
    renderWithProviders(<BriefReview spec={spec} />)
    await user.click(screen.getByRole('button', { name: 'Confirm and write spec' }))
    await waitFor(() => expect(bodies).toEqual([{ brief: null }]))
  })

  it('confirms the edited text after Edit', async () => {
    const bodies = captureConfirm()
    const user = userEvent.setup()
    renderWithProviders(<BriefReview spec={spec} />)
    await user.click(screen.getByRole('button', { name: /^edit$/i }))
    const box = screen.getByRole('textbox', { name: /brief/i })
    await user.clear(box)
    await user.type(box, 'My own brief')
    await user.click(screen.getByRole('button', { name: 'Confirm and write spec' }))
    await waitFor(() => expect(bodies).toEqual([{ brief: 'My own brief' }]))
  })

  it('keeps the brief readable but disables its actions while the agent reworks it', () => {
    renderWithProviders(<BriefReview spec={{ ...spec, status: 'generating' }} />)
    expect(screen.getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Edit' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Confirm and write spec' })).toBeDisabled()
  })

  describe('with open questions', () => {
    const REASON = 'The brief still has open questions. Answer them in the chat before you confirm it.'
    const question = { role: 'agent' as const, content: 'Which currency?', at: '2026-12-11T09:00:00Z' }
    const confirm = () => screen.getByRole('button', { name: 'Confirm and write spec' })

    it.each<[string, Partial<Spec>]>([
      ['a question waits for an answer', { refine_messages: [question] }],
      ['a category is not clear', { brief_state: createBriefState({ constraints: 'ambiguous' }) }],
    ])('cannot be confirmed, and says why, when %s', (_, open) => {
      const { rerender } = renderWithProviders(<BriefReview spec={{ ...spec, ...open }} />)
      expect(screen.getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
      expect(confirm()).toBeDisabled()
      expect(confirm()).toHaveAccessibleDescription(REASON)
      expect(briefText()).not.toContainElement(screen.getByText(REASON))
      expect(screen.getByRole('button', { name: 'Edit' })).toBeEnabled()

      rerender(<BriefReview spec={spec} />)
      expect(confirm()).toBeEnabled()
      expect(confirm()).not.toHaveAccessibleDescription()
    })

    it('gives no such reason while the agent works on the answer', () => {
      const brief_state = createBriefState({ constraints: 'ambiguous' })
      renderWithProviders(<BriefReview spec={{ ...spec, brief_state, status: 'generating' }} />)
      expect(confirm()).toBeDisabled()
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()
    })
  })

  describe('Save', () => {
    /** Opens the editor and replaces its text. */
    async function editBrief(user: ReturnType<typeof userEvent.setup>, text: string) {
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      const box = screen.getByRole('textbox', { name: 'Brief' })
      await user.clear(box)
      await user.type(box, text)
      return box
    }

    it('stores the edit without confirming it, then shows the saved brief', async () => {
      const confirms = captureConfirm()
      const saves: unknown[] = []
      let stored = spec
      server.use(
        http.get('*/api/specs/spec-1', () => HttpResponse.json(stored)),
        http.put('*/api/specs/spec-1/brief', async ({ request }) => {
          const body = (await request.json()) as { brief: string }
          saves.push(body)
          stored = { ...spec, brief: body.brief }
          return HttpResponse.json(stored)
        }),
      )
      function LoadedReview() {
        const { data } = useSpec('spec-1')
        return data ? <BriefReview spec={data} /> : null
      }
      const user = userEvent.setup()
      renderWithProviders(<LoadedReview />)
      await screen.findByRole('button', { name: 'Edit' })
      await editBrief(user, '# My own brief')
      await user.click(screen.getByRole('button', { name: 'Save' }))

      expect(await screen.findByRole('heading', { name: 'My own brief' })).toBeInTheDocument()
      expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
      expect(saves).toEqual([{ brief: '# My own brief' }])
      expect(confirms).toEqual([])
      await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Brief saved.'))
    })

    // The brief is back before the list is, and that alone closes the editor.
    it('shows the toast even when the list takes longer than the brief', async () => {
      let stored = spec
      let lists = 0
      let endList = () => {}
      const list = new Promise<void>((resolve) => (endList = resolve))
      server.use(
        http.get('*/api/specs/spec-1', () => HttpResponse.json(stored)),
        http.get('*/api/specs', async () => {
          if (++lists > 1) await list
          return HttpResponse.json([stored])
        }),
        http.put('*/api/specs/spec-1/brief', async ({ request }) => {
          stored = { ...stored, ...((await request.json()) as { brief: string }) }
          return HttpResponse.json(stored)
        }),
      )
      function Workspace() {
        useSpecs()
        const { data } = useSpec('spec-1')
        return data ? <BriefReview spec={data} /> : null
      }
      const user = userEvent.setup()
      renderWithProviders(<Workspace />)
      await screen.findByRole('button', { name: 'Edit' })
      await editBrief(user, '# My own brief')
      await user.click(screen.getByRole('button', { name: 'Save' }))
      expect(await screen.findByRole('heading', { name: 'My own brief' })).toBeInTheDocument()

      endList()
      await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Brief saved.'))
    })

    it('needs a text that changed and is not blank, and Cancel closes the editor', async () => {
      const user = userEvent.setup()
      renderWithProviders(<BriefReview spec={spec} />)
      expect(screen.queryByRole('button', { name: 'Save' })).not.toBeInTheDocument()

      await user.click(screen.getByRole('button', { name: 'Edit' }))
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
      await user.type(screen.getByRole('textbox', { name: 'Brief' }), '!')
      expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled()
      await user.clear(screen.getByRole('textbox', { name: 'Brief' }))
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
      expect(screen.getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
    })

    it('keeps the edit open and shows the server message when it fails', async () => {
      server.use(
        http.put('*/api/specs/spec-1/brief', () =>
          HttpResponse.json({ message: 'The agent is still running.' }, { status: 409 }),
        ),
      )
      const user = userEvent.setup()
      renderWithProviders(<BriefReview spec={spec} />)
      const box = await editBrief(user, 'My own brief')
      await user.click(screen.getByRole('button', { name: 'Save' }))

      await waitFor(() => expect(toast.error).toHaveBeenCalledWith('The agent is still running.'))
      expect(box).toHaveValue('My own brief')
    })

    it('waits for a run to end', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
      const box = await editBrief(user, 'My own brief')
      rerender(<BriefReview spec={{ ...spec, status: 'generating' }} />)
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
      expect(box).toHaveValue('My own brief')
    })
  })

  describe('when a new brief arrives during an edit', () => {
    const second = { ...spec, brief: '# Second brief' }
    const notice = () => screen.queryByText(/^The brief changed since you started editing\./)

    it('closes an edit without changes', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))

      rerender(<BriefReview spec={second} />)
      expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
      expect(screen.getByRole('heading', { name: 'Second brief' })).toBeInTheDocument()
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      expect(screen.getByRole('textbox', { name: 'Brief' })).toHaveValue('# Second brief')
      expect(notice()).not.toBeInTheDocument()
    })

    it('keeps an edit with changes, where the user is writing, and says that the brief changed', async () => {
      const bodies = captureConfirm()
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      const box = screen.getByRole('textbox', { name: 'Brief' })
      await user.type(box, ' my edit')
      expect(notice()).not.toBeInTheDocument()

      rerender(<BriefReview spec={second} />)
      expect(screen.getByRole('textbox', { name: 'Brief' })).toBe(box)
      expect(box).toHaveFocus()
      expect(box).toHaveValue(`${spec.brief} my edit`)
      expect(notice()).toHaveTextContent(
        'The brief changed since you started editing. Saving or confirming your edit replaces the new version.',
      )
      expect(notice()).toHaveAttribute('role', 'status')
      expect(briefText()).not.toContainElement(notice())

      await user.click(screen.getByRole('button', { name: 'Confirm and write spec' }))
      await waitFor(() => expect(bodies).toEqual([{ brief: `${spec.brief} my edit` }]))
    })

    it('shows the new brief once that edit is cancelled', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      await user.type(screen.getByRole('textbox', { name: 'Brief' }), ' my edit')
      rerender(<BriefReview spec={second} />)

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(screen.getByRole('heading', { name: 'Second brief' })).toBeInTheDocument()
      expect(notice()).not.toBeInTheDocument()
    })
  })
})
