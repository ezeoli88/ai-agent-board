import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { RefineConversation } from '../refine-conversation'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const messages = [
  { role: 'agent' as const, content: 'Which provider?', at: '2026-12-11T09:00:01Z' },
  { role: 'user' as const, content: 'Stripe', at: '2026-12-11T09:00:05Z' },
  { role: 'agent' as const, content: 'Which **currency**?', at: '2026-12-11T09:00:09Z' },
]

describe('RefineConversation', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })
  beforeEach(() => vi.mocked(toast.error).mockClear())

  it('renders the messages in order, agent through Markdown', () => {
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} />,
    )
    const items = screen.getAllByRole('listitem')
    expect(items.map((li) => li.textContent)).toEqual(['Which provider?', 'Stripe', 'Which currency?'])
    expect(screen.getByText('currency').tagName).toBe('STRONG')
  })

  it('disables the input and shows a hint while the agent is thinking', () => {
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'generating', refine_messages: messages })} />,
    )
    expect(screen.getByRole('textbox')).toBeDisabled()
    expect(screen.getByText('Agent is thinking…')).toBeInTheDocument()
  })

  it('posts the answer', async () => {
    const bodies: unknown[] = []
    server.use(
      http.post('*/api/specs/spec-1/feedback', async ({ request }) => {
        bodies.push(await request.json())
        return HttpResponse.json({ status: 'feedback_sent' })
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} />,
    )
    await user.type(screen.getByPlaceholderText('Answer the agent…'), 'EUR')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() => expect(bodies).toEqual([{ message: 'EUR' }]))
  })

  it('shows the server message in a toast on error', async () => {
    server.use(
      http.post('*/api/specs/spec-1/feedback', () =>
        HttpResponse.json(
          { message: 'The agent is still thinking. Wait for its question before answering.' },
          { status: 409 },
        ),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} />,
    )
    await user.type(screen.getByPlaceholderText('Answer the agent…'), 'EUR')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('still thinking')),
    )
  })
})
