import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import type { SpecLogEntry } from '../../../hooks/use-spec-sse'
import type { Spec } from '../../../types'
import { RefineConversation } from '../refine-conversation'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const messages = [
  { role: 'agent' as const, content: 'Which provider?', at: '2026-12-11T09:00:01Z' },
  { role: 'user' as const, content: 'Stripe', at: '2026-12-11T09:00:05Z' },
  { role: 'agent' as const, content: 'Which **currency**?', at: '2026-12-11T09:00:09Z' },
]

const logs: SpecLogEntry[] = [
  { id: '1', timestamp: '2026-12-11T09:00:10Z', level: 'info', message: 'Tool: Read: package.json' },
]

describe('RefineConversation', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })
  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    vi.mocked(Element.prototype.scrollIntoView).mockClear()
  })

  it('renders the messages in order, agent through Markdown', () => {
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
    )
    const items = screen.getAllByRole('listitem')
    expect(items.map((li) => li.textContent)).toEqual(['Which provider?', 'Stripe', 'Which currency?'])
    expect(screen.getByText('currency').tagName).toBe('STRONG')
  })

  it('disables the input and shows a hint while the agent is thinking', () => {
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'generating', refine_messages: messages })} logs={[]} />,
    )
    expect(screen.getByRole('textbox')).toBeDisabled()
    expect(screen.getByText('Agent is thinking…')).toBeInTheDocument()
  })

  it('shows the run log after the messages only while the agent runs', () => {
    const spec = createMockSpec({ status: 'generating', refine_messages: messages })
    const { rerender } = renderWithProviders(<RefineConversation spec={spec} logs={logs} />)
    const conversation = screen.getByRole('list', { name: 'Questions and answers' })
    const output = screen.getByRole('list', { name: 'Agent output' })
    expect(within(output).getByText('Tool: Read: package.json')).toBeInTheDocument()
    expect(conversation).not.toContainElement(output)
    expect(conversation.compareDocumentPosition(output)).toBe(Node.DOCUMENT_POSITION_FOLLOWING)

    rerender(<RefineConversation spec={{ ...spec, status: 'ready' }} logs={logs} />)
    expect(screen.queryByRole('list', { name: 'Agent output' })).not.toBeInTheDocument()
  })

  it('scrolls to the end when a run starts, but not on each log entry or when it ends', () => {
    const scrollIntoView = vi.mocked(Element.prototype.scrollIntoView)
    const ready = createMockSpec({ status: 'ready', refine_messages: messages })
    const generating: Spec = { ...ready, status: 'generating' }
    const { rerender } = renderWithProviders(<RefineConversation spec={ready} logs={[]} />)
    scrollIntoView.mockClear()

    rerender(<RefineConversation spec={generating} logs={[]} />)
    expect(scrollIntoView).toHaveBeenCalledTimes(1)
    // Not the default `start`: with content below the chat, that scrolls the panel past it.
    expect(scrollIntoView).toHaveBeenCalledWith({ behavior: 'smooth', block: 'nearest' })

    rerender(<RefineConversation spec={generating} logs={logs} />)
    rerender(<RefineConversation spec={generating} logs={[...logs, { ...logs[0], id: '2' }]} />)
    expect(scrollIntoView).toHaveBeenCalledTimes(1)

    // A failed run adds no message: the panel stays put, so Retry is not scrolled away.
    rerender(<RefineConversation spec={{ ...ready, status: 'failed' }} logs={logs} />)
    expect(scrollIntoView).toHaveBeenCalledTimes(1)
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
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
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
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
    )
    await user.type(screen.getByPlaceholderText('Answer the agent…'), 'EUR')
    await user.click(screen.getByRole('button', { name: /send/i }))
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('still thinking')),
    )
  })
})
