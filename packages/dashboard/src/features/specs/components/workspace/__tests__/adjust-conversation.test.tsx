import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { AdjustConversation } from '../adjust-conversation'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const messages = [
  { role: 'agent' as const, content: 'Generated the spec and **5** tasks.', at: '2026-12-11T09:00:01Z' },
  { role: 'user' as const, content: 'Split T002', at: '2026-12-11T09:00:05Z' },
]

describe('AdjustConversation', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })
  beforeEach(() => vi.mocked(toast.error).mockClear())

  it('shows the empty hint', () => {
    renderWithProviders(<AdjustConversation spec={createMockSpec({ stage: 'validate', status: 'ready' })} />)
    expect(
      screen.getByText(
        'Ask for changes to the spec or the tasks. The agent regenerates both, then validation runs again.',
      ),
    ).toBeInTheDocument()
  })

  it('renders agent turns as Markdown and user turns as text', () => {
    renderWithProviders(
      <AdjustConversation spec={createMockSpec({ status: 'ready', generate_messages: messages })} />,
    )
    expect(screen.getByText('5').tagName).toBe('STRONG')
    expect(screen.getByText('Split T002')).toBeInTheDocument()
  })

  it('is disabled while generating', () => {
    renderWithProviders(
      <AdjustConversation spec={createMockSpec({ status: 'generating', generate_messages: messages })} />,
    )
    expect(screen.getByRole('textbox')).toBeDisabled()
    expect(screen.getByText('Agent is working…')).toBeInTheDocument()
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
    renderWithProviders(<AdjustConversation spec={createMockSpec({ status: 'ready' })} />)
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
    renderWithProviders(<AdjustConversation spec={createMockSpec({ status: 'ready' })} />)
    await user.type(screen.getByPlaceholderText('Ask for changes…'), 'x')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('The agent is still running for this spec. Wait for it to finish.'),
    )
  })
})
