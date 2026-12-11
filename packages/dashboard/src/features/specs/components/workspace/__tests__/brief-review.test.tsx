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
  it('renders the brief as Markdown', () => {
    renderWithProviders(<BriefReview spec={spec} />)
    expect(screen.getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
  })

  it('confirms without edits by posting a null brief', async () => {
    const bodies = captureConfirm()
    const user = userEvent.setup()
    renderWithProviders(<BriefReview spec={spec} />)
    await user.click(screen.getByRole('button', { name: /confirm brief/i }))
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
    await user.click(screen.getByRole('button', { name: /confirm brief/i }))
    await waitFor(() => expect(bodies).toEqual([{ brief: 'My own brief' }]))
  })

  it('disables confirmation while the agent is generating', () => {
    renderWithProviders(<BriefReview spec={{ ...spec, status: 'generating' }} />)
    expect(screen.getByRole('button', { name: /confirm brief/i })).toBeDisabled()
  })

  it('renders nothing without a brief or outside refine', () => {
    const { container, rerender } = renderWithProviders(<BriefReview spec={{ ...spec, brief: null }} />)
    expect(container).toBeEmptyDOMElement()
    rerender(<BriefReview spec={{ ...spec, stage: 'generate' }} />)
    expect(container).toBeEmptyDOMElement()
  })

  it('renders nothing while a category is still open, even with a brief', () => {
    const { container, rerender } = renderWithProviders(
      <BriefReview spec={{ ...spec, brief_state: createBriefState({ constraints: 'ambiguous' }) }} />,
    )
    expect(container).toBeEmptyDOMElement()
    rerender(<BriefReview spec={{ ...spec, brief_state: null }} />)
    expect(container).toBeEmptyDOMElement()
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

describe('BriefReview (confirmed)', () => {
  it('offers to reopen instead of confirming', async () => {
    let reopened = false
    server.use(
      http.post('*/api/specs/spec-1/reopen-brief', () => {
        reopened = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <BriefReview spec={{ ...spec, brief_confirmed_at: '2026-12-11T10:00:00Z' }} />,
    )
    expect(screen.queryByRole('button', { name: /confirm brief/i })).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /reopen/i }))
    await waitFor(() => expect(reopened).toBe(true))
  })
})
