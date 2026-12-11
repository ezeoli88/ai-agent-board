import { createMockSpec } from '@/test/fixtures'
import { beforeAll, describe, it, expect, vi } from 'vitest'
import { act, screen, waitFor } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import type { Spec, SpecStatus } from '../../types'
import { SpecChat } from '../spec-chat'

interface FakeEventSource {
  url: string
  simulateOpen: () => void
  simulateMessage: (type: string, data: string) => void
  simulateError: () => void
}

function latestEventSource(): FakeEventSource {
  const instances = (EventSource as unknown as { instances: FakeEventSource[] }).instances
  return instances[instances.length - 1]
}

function buildSpec(status: SpecStatus): Spec {
  return createMockSpec({
    title: 'quiero migrar esto a java',
    user_input: 'quiero migrar esto a java',
    draft_spec: '# Spec',
    status,
  })
}

function chat(id: string, role: 'user' | 'assistant', content: string, timestamp: string) {
  return JSON.stringify({ id, role, content, timestamp })
}

describe('SpecChat', () => {
  beforeAll(() => {
    // jsdom has no layout, so it does not implement scrollIntoView.
    Element.prototype.scrollIntoView = vi.fn()
  })

  it('shows the chat of a spec that moved to Ready', async () => {
    renderWithProviders(<SpecChat spec={buildSpec('ready')} />)

    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('chat_message', chat('m1', 'user', 'quiero migrar esto a java', '2026-12-11T09:00:01Z'))
      es.simulateMessage('chat_message', chat('m2', 'assistant', 'Here is your migration spec', '2026-12-11T09:00:05Z'))
      es.simulateMessage('status', JSON.stringify({ status: 'ready' }))
      es.simulateMessage('complete', JSON.stringify({ message: 'done' }))
    })

    expect(await screen.findByText('Here is your migration spec')).toBeInTheDocument()
    expect(screen.getByText('quiero migrar esto a java', { selector: 'p' })).toBeInTheDocument()
    expect(screen.queryByText(/start refining to chat/i)).not.toBeInTheDocument()
  })

  it('keeps the message the user sent when the agent replies, and shows it once after a replay', async () => {
    server.use(
      http.post('*/api/specs/:id/feedback', () => HttpResponse.json({ status: 'feedback_sent' })),
    )
    const user = userEvent.setup()
    renderWithProviders(<SpecChat spec={buildSpec('generating')} />)

    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })

    await user.type(screen.getByPlaceholderText(/send feedback/i), 'agrega tests{Enter}')
    expect(await screen.findByText('agrega tests')).toBeInTheDocument()

    // The server stores the user's message but does not broadcast it.
    act(() => {
      es.simulateMessage('chat_message', chat('m2', 'assistant', 'Adding tests', new Date().toISOString()))
    })
    expect(await screen.findByText('Adding tests')).toBeInTheDocument()
    expect(screen.getByText('agrega tests')).toBeInTheDocument()

    // A new connection replays the stored copy of the user's message.
    act(() => es.simulateError())
    await waitFor(() => expect(latestEventSource()).not.toBe(es), { timeout: 5000 })
    const replay = latestEventSource()
    act(() => {
      replay.simulateOpen()
      replay.simulateMessage('chat_message', chat('m1', 'user', 'agrega tests', new Date().toISOString()))
      replay.simulateMessage('chat_message', chat('m2', 'assistant', 'Adding tests', new Date().toISOString()))
      replay.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })

    await waitFor(() => expect(screen.getAllByText('agrega tests')).toHaveLength(1))
    expect(screen.getAllByText('Adding tests')).toHaveLength(1)
  }, 10_000) // waits out the hook's real 3 s reconnect delay

  it('hides agent state blocks from assistant messages', async () => {
    renderWithProviders(<SpecChat spec={buildSpec('ready')} />)
    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage(
        'chat_message',
        chat('m1', 'assistant', 'Which provider?\n---REFINE_STATE_START---\n{"x":1}\n---REFINE_STATE_END---', '2026-12-11T09:00:05Z'),
      )
    })
    expect(await screen.findByText('Which provider?')).toBeInTheDocument()
    expect(screen.queryByText(/REFINE_STATE/)).not.toBeInTheDocument()
  })
})
