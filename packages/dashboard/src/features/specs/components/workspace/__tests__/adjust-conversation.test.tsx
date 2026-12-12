import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec, createMockValidation } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import type { Spec } from '../../../types'
import { AdjustConversation } from '../adjust-conversation'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const messages = [
  { role: 'agent' as const, content: 'Generated the spec and **5** tasks.', at: '2026-12-11T09:00:01Z' },
  { role: 'user' as const, content: 'Split T002', at: '2026-12-11T09:00:05Z' },
]

function Conversation({ spec, onOpenSpec = () => {} }: { spec: Spec; onOpenSpec?: () => void }) {
  return <AdjustConversation spec={spec} onOpenSpec={onOpenSpec} />
}

describe('AdjustConversation', () => {
  beforeEach(() => vi.mocked(toast.error).mockClear())

  it('shows the empty hint', () => {
    renderWithProviders(<Conversation spec={createMockSpec({ stage: 'validate', status: 'ready' })} />)
    expect(
      screen.getByText(
        'Ask for changes to the spec or the tasks. The agent rewrites both, then checks for gaps again.',
      ),
    ).toBeInTheDocument()
  })

  it('renders agent turns as Markdown and user turns as text', () => {
    renderWithProviders(
      <Conversation spec={createMockSpec({ status: 'ready', generate_messages: messages })} />,
    )
    expect(screen.getByText('5').tagName).toBe('STRONG')
    expect(screen.getByText('Split T002')).toBeInTheDocument()
  })

  it('is disabled while generating', () => {
    renderWithProviders(
      <Conversation spec={createMockSpec({ status: 'generating', generate_messages: messages })} />,
    )
    expect(screen.getByRole('textbox')).toBeDisabled()
    expect(screen.getByText('Agent is working…')).toBeInTheDocument()
  })

  // jsdom has no `scrollIntoView`, so this also proves that nothing calls it: it would move the panel too.
  it('scrolls its own list to the end on a new message and when a run starts', () => {
    // jsdom has no layout: every element reports this height.
    const scrollHeight = vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockReturnValue(500)
    const spec = createMockSpec({ stage: 'validate', status: 'ready', generate_messages: messages.slice(0, 1) })
    const { rerender } = renderWithProviders(<Conversation spec={spec} />)
    const chat = screen.getByRole('region', { name: 'Chat messages' })
    expect(chat).toContainElement(screen.getByRole('list', { name: 'Adjust conversation' }))
    expect(chat).not.toContainElement(screen.getByRole('textbox'))
    expect(chat.scrollTop).toBe(500)

    scrollHeight.mockReturnValue(800)
    rerender(<Conversation spec={{ ...spec, generate_messages: messages }} />)
    expect(chat.scrollTop).toBe(800)

    chat.scrollTop = 0
    rerender(<Conversation spec={{ ...spec, status: 'generating', generate_messages: messages }} />)
    expect(chat.scrollTop).toBe(800)
  })

  describe('what the other tab has, where the panes are tabs', () => {
    const gap = { id: 'V001', kind: 'missing', artifact: 'tasks', description: 'No test' } as const

    it.each<[string, Partial<Spec>]>([
      ['Ready to write spec', { stage: 'generate', status: 'ready' }],
      ['Agent run failed', { stage: 'generate', status: 'failed' }],
      ['Stopped', { stage: 'generate', status: 'cancelled' }],
      ['Agent run failed', { stage: 'validate', status: 'failed' }],
      ['Stopped', { stage: 'validate', status: 'cancelled' }],
      ['Not checked', { stage: 'validate', status: 'ready' }],
      ['1 gap', { stage: 'validate', status: 'ready', validation: createMockValidation({ gaps: [gap] }) }],
      ['Ready to code', { stage: 'validate', status: 'ready', validation: createMockValidation() }],
    ])('says "%s" above the input and opens the spec', async (text, overrides) => {
      const onOpenSpec = vi.fn()
      const user = userEvent.setup()
      renderWithProviders(<Conversation spec={createMockSpec(overrides)} onOpenSpec={onOpenSpec} />)

      const notice = screen.getByText(text).parentElement!
      // Side by side, the spec is on screen.
      expect(notice).toHaveClass('@panes:hidden')
      expect(screen.getByRole('region', { name: 'Chat messages' })).not.toContainElement(notice)
      expect(notice.compareDocumentPosition(screen.getByRole('textbox'))).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
      // Retry has one place: next to the spec.
      expect(screen.queryByRole('button', { name: 'Retry' })).not.toBeInTheDocument()

      await user.click(screen.getByRole('button', { name: 'Open the spec' }))
      expect(onOpenSpec).toHaveBeenCalledOnce()
    })

    it.each<Spec['stage']>(['generate', 'validate'])('says nothing while the agent works (%s)', (stage) => {
      renderWithProviders(<Conversation spec={createMockSpec({ stage, status: 'generating' })} />)
      expect(screen.queryByRole('button', { name: 'Open the spec' })).not.toBeInTheDocument()
    })
  })

  it('has no Add files button: only the refine agent reads attachments', () => {
    renderWithProviders(<Conversation spec={createMockSpec({ stage: 'validate', status: 'ready' })} />)
    expect(screen.queryByRole('button', { name: 'Add files' })).not.toBeInTheDocument()
  })

  it('posts the feedback and clears the input', async () => {
    const bodies: unknown[] = []
    server.use(
      http.post('*/api/specs/spec-1/feedback', async ({ request }) => {
        bodies.push(await request.json())
        return HttpResponse.json({ status: 'agent_resumed' })
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Conversation spec={createMockSpec({ status: 'ready' })} />)
    await user.type(screen.getByPlaceholderText('Ask for changes…'), 'Add tests')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() => expect(bodies).toEqual([{ message: 'Add tests' }]))
    await waitFor(() => expect(screen.getByRole('textbox')).toHaveValue(''))
  })

  it('shows the server message in a toast on error', async () => {
    server.use(
      http.post('*/api/specs/spec-1/feedback', () =>
        HttpResponse.json({ message: 'The agent is still running for this spec. Wait for it to finish.' }, { status: 409 }),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(<Conversation spec={createMockSpec({ status: 'ready' })} />)
    await user.type(screen.getByPlaceholderText('Ask for changes…'), 'x')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('The agent is still running for this spec. Wait for it to finish.'),
    )
  })
})
