import { describe, expect, it } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { BriefReview } from '../brief-review'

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

  it('closes an open edit when the agent proposes a new brief', async () => {
    const user = userEvent.setup()
    const { rerender } = renderWithProviders(<BriefReview spec={spec} />)
    await user.click(screen.getByRole('button', { name: /^edit$/i }))
    await user.type(screen.getByRole('textbox', { name: /brief/i }), ' my unsaved edit')

    rerender(<BriefReview spec={{ ...spec, brief: '# Second brief' }} />)

    expect(screen.queryByRole('textbox', { name: /brief/i })).not.toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Second brief' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /^edit$/i }))
    expect(screen.getByRole('textbox', { name: /brief/i })).toHaveValue('# Second brief')
  })
})
