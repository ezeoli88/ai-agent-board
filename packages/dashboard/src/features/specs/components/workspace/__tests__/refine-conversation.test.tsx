import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { specsApi } from '@/lib/api-client'
import { server } from '@/test/msw-server'
import { useDraftStore } from '@/stores/draft-store'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { reloadDrafts } from '@/test/reload-drafts'
import { createTestQueryClient, fireEvent, renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import type { SpecLogEntry } from '../../../hooks/use-spec-sse'
import type { Spec, SpecAttachment } from '../../../types'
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

/** The part of the chat that scrolls. */
const chatMessages = () => screen.getByRole('region', { name: 'Chat messages' })

/** jsdom has no layout: every element reports the height set here. */
function mockScrollHeight(height: number) {
  return vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockReturnValue(height)
}

describe('RefineConversation', () => {
  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    server.use(http.get('*/api/specs/spec-1/attachments', () => HttpResponse.json([])))
  })

  it('renders the messages in order, agent through Markdown', () => {
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
    )
    const items = screen.getAllByRole('listitem')
    expect(items.map((li) => li.textContent)).toEqual(['Which provider?', 'Stripe', 'Which currency?'])
    expect(screen.getByText('currency').tagName).toBe('STRONG')
  })

  it("shows the line breaks of the agent's question", () => {
    const question = { ...messages[0], content: 'Which one?\nA) Email\nB) In-app' }
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: [question] })} logs={[]} />,
    )
    expect(screen.getByRole('listitem').querySelectorAll('br')).toHaveLength(2)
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

  // jsdom has no `scrollIntoView`, so these also prove that nothing calls it: it would move the panel too.
  it('scrolls its own list to the log when a run starts, but not on each log entry or when it ends', () => {
    mockScrollHeight(500)
    const ready = createMockSpec({ status: 'ready', refine_messages: messages })
    const generating: Spec = { ...ready, status: 'generating' }
    const { rerender } = renderWithProviders(<RefineConversation spec={ready} logs={[]} />)
    chatMessages().scrollTop = 0

    rerender(<RefineConversation spec={generating} logs={logs} />)
    expect(chatMessages().scrollTop).toBe(500)
    expect(chatMessages()).toContainElement(screen.getByRole('list', { name: 'Agent output' }))

    // The user scrolls up to read while the agent works.
    chatMessages().scrollTop = 120
    rerender(<RefineConversation spec={generating} logs={[...logs, { ...logs[0], id: '2' }]} />)
    expect(chatMessages().scrollTop).toBe(120)
    rerender(<RefineConversation spec={{ ...ready, status: 'failed' }} logs={logs} />)
    expect(chatMessages().scrollTop).toBe(120)
  })

  it('scrolls its own list to a new message', () => {
    const scrollHeight = mockScrollHeight(500)
    const spec = createMockSpec({ status: 'ready', refine_messages: messages.slice(0, 2) })
    const { rerender } = renderWithProviders(<RefineConversation spec={spec} logs={[]} />)
    expect(chatMessages().scrollTop).toBe(500)

    scrollHeight.mockReturnValue(800)
    rerender(<RefineConversation spec={{ ...spec, refine_messages: messages }} logs={[]} />)
    expect(chatMessages().scrollTop).toBe(800)
  })

  it('shows a notice between the messages and the answer box, where it does not scroll away', () => {
    const spec = createMockSpec({ status: 'failed', refine_messages: messages })
    renderWithProviders(<RefineConversation spec={spec} logs={[]} notice={<p>Agent run failed</p>} />)
    const notice = screen.getByText('Agent run failed')
    expect(chatMessages()).not.toContainElement(notice)
    expect(chatMessages().compareDocumentPosition(notice)).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
    expect(notice.compareDocumentPosition(screen.getByRole('textbox'))).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
  })

  // Side by side, they are in the other pane.
  it('shows the security warnings above the messages, where the panes are tabs', () => {
    const finding = { file: 'notes.md', kind: 'api_key', excerpt: 'sk-live-abc…', action: 'redact' }
    const brief_state = { ...createBriefState({ user: 'missing' }), security_findings: [finding] }
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages, brief_state })} logs={[]} />,
    )
    const warnings = screen.getByRole('heading', { name: 'Security warnings' }).parentElement!
    expect(within(warnings).getByText('notes.md')).toBeInTheDocument()
    expect(warnings).toHaveClass('@panes:hidden', 'overflow-y-auto')
    expect(warnings.compareDocumentPosition(chatMessages())).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
  })

  describe('with a brief ready to confirm', () => {
    const briefReady = createMockSpec({
      status: 'ready',
      brief: '# Brief',
      brief_state: createBriefState(),
      refine_messages: messages.slice(0, 2),
    })

    const readyNote = () => screen.queryByText(/^The brief is ready\./)

    it('ends the messages with a note that says so, and scrolls to it', () => {
      mockScrollHeight(500)
      const asking = { ...briefReady, brief: null, brief_state: null }
      const { rerender } = renderWithProviders(<RefineConversation spec={asking} logs={[]} />)
      expect(readyNote()).not.toBeInTheDocument()
      chatMessages().scrollTop = 0

      // The server adds no message for the brief.
      rerender(<RefineConversation spec={briefReady} logs={[]} />)
      expect(readyNote()).toHaveTextContent(
        'The brief is ready. Read it and confirm it to write the spec, or ask for changes here.',
      )
      expect(chatMessages()).toContainElement(readyNote())
      expect(
        screen.getByRole('list', { name: 'Questions and answers' }).compareDocumentPosition(readyNote()!),
      ).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
      expect(chatMessages().scrollTop).toBe(500)
    })

    it.each<Spec['status']>(['generating', 'failed', 'cancelled'])('has no such note while it is %s', (status) => {
      renderWithProviders(<RefineConversation spec={{ ...briefReady, status }} logs={[]} />)
      expect(readyNote()).not.toBeInTheDocument()
      expect(screen.queryByRole('button', { name: 'Open the brief' })).not.toBeInTheDocument()
    })

    it('opens the brief from the note', async () => {
      const onOpenBrief = vi.fn()
      const user = userEvent.setup()
      renderWithProviders(<RefineConversation spec={briefReady} logs={[]} onOpenBrief={onOpenBrief} />)
      await user.click(screen.getByRole('button', { name: 'Open the brief' }))
      expect(onOpenBrief).toHaveBeenCalledOnce()
    })

    it('asks for changes to the brief instead of an answer', () => {
      renderWithProviders(<RefineConversation spec={briefReady} logs={[]} />)
      expect(screen.getByRole('textbox', { name: 'Your answer' })).toHaveAttribute(
        'placeholder',
        'Ask for changes to the brief…',
      )
    })
  })

  describe('attached files', () => {
    const notes = {
      id: 'a1',
      spec_id: 'spec-1',
      filename: 'notes.md',
      mime_type: 'text/markdown',
      size_bytes: 2048,
      created_at: '2026-12-11T09:00:00Z',
    }
    beforeEach(() => {
      server.use(http.get('*/api/specs/spec-1/attachments', () => HttpResponse.json([notes])))
    })

    it('are in the answer box, out of the part that scrolls, and do not enable Send on their own', async () => {
      renderWithProviders(
        <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
      )
      const files = await screen.findByRole('list', { name: 'Attached files' })
      const addFiles = screen.getByRole('button', { name: 'Add files' })
      for (const element of [files, addFiles]) {
        expect(chatMessages()).not.toContainElement(element)
        expect(chatMessages().compareDocumentPosition(element)).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
      }
      expect(addFiles).toBeEnabled()
      expect(screen.getByRole('button', { name: 'Send answer' })).toBeDisabled()
    })

    it('cannot change while the agent runs', async () => {
      renderWithProviders(
        <RefineConversation spec={createMockSpec({ status: 'generating', refine_messages: messages })} logs={[]} />,
      )
      expect(await screen.findByRole('button', { name: 'Remove notes.md' })).toBeDisabled()
      expect(screen.getByRole('button', { name: 'Add files' })).toBeDisabled()
    })

    // The server gives the run the files it has when the message arrives.
    it('hold the message back until they are uploaded', async () => {
      const sendFeedback = vi.spyOn(specsApi, 'sendFeedback').mockResolvedValue({ status: 'agent_resumed' })
      let finishUpload = () => {}
      vi.spyOn(specsApi, 'uploadAttachments').mockReturnValue(
        new Promise<SpecAttachment[]>((resolve) => (finishUpload = () => resolve([notes]))),
      )
      const user = userEvent.setup()
      renderWithProviders(
        <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
      )
      const answer = screen.getByRole('textbox', { name: 'Your answer' })
      const send = screen.getByRole('button', { name: 'Send answer' })
      await user.type(answer, 'See the notes')
      expect(send).toBeEnabled()

      await user.upload(document.querySelector<HTMLInputElement>('input[type="file"]')!, new File(['x'], 'notes.md'))
      expect(await screen.findByText('Uploading…')).toBeInTheDocument()
      expect(send).toBeDisabled()
      await user.type(answer, '{Enter}')
      expect(sendFeedback).not.toHaveBeenCalled()
      expect(answer).toHaveValue('See the notes')

      finishUpload()
      await waitFor(() => expect(send).toBeEnabled())
      await user.type(answer, '{Enter}')
      await waitFor(() => expect(sendFeedback).toHaveBeenCalledWith('spec-1', 'See the notes'))
    })

    it('cannot change while a message is on its way: that run would not get them', async () => {
      vi.spyOn(specsApi, 'sendFeedback').mockReturnValue(new Promise(() => {}))
      const user = userEvent.setup()
      renderWithProviders(
        <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
      )
      await user.type(screen.getByRole('textbox', { name: 'Your answer' }), 'See the notes{Enter}')
      await waitFor(() => expect(screen.getByRole('button', { name: 'Add files' })).toBeDisabled())
    })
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

  it('takes no more text while the answer is on its way, then clears the box', async () => {
    let accept = () => {}
    const response = new Promise<void>((resolve) => (accept = resolve))
    server.use(
      http.post('*/api/specs/spec-1/feedback', async () => {
        await response
        return HttpResponse.json({ status: 'feedback_sent' })
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <RefineConversation spec={createMockSpec({ status: 'ready', refine_messages: messages })} logs={[]} />,
    )
    const box = screen.getByRole('textbox', { name: 'Your answer' })
    await user.type(box, 'EUR{Enter}')
    await waitFor(() => expect(box).toHaveAttribute('readonly'))
    await user.type(box, ' or USD')
    expect(box).toHaveValue('EUR')

    accept()
    await waitFor(() => expect(box).toHaveValue(''))
    expect(box).not.toHaveAttribute('readonly')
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

  describe('an answer that was not sent', () => {
    const asking = createMockSpec({ status: 'ready', refine_messages: messages })
    const box = () => screen.getByRole('textbox', { name: 'Your answer' })
    const draft = () => useDraftStore.getState().texts['spec-refine:spec-1']

    /** Opens the chat of a spec, in the same app each time. */
    function setup() {
      const queryClient = createTestQueryClient()
      const user = userEvent.setup()
      return {
        user,
        open: (spec: Spec) => renderWithProviders(<RefineConversation spec={spec} logs={[]} />, { queryClient }),
      }
    }

    /** The server answers when the test says so. */
    function holdFeedback() {
      const held = { requests: 0, accept: () => {}, refuse: (_message: string) => {} }
      const answer = new Promise<Response>((resolve) => {
        held.accept = () => resolve(HttpResponse.json({ status: 'agent_resumed' }))
        held.refuse = (message) => resolve(HttpResponse.json({ message }, { status: 409 }))
      })
      server.use(
        http.post('*/api/specs/spec-1/feedback', () => {
          held.requests++
          return answer
        }),
      )
      return held
    }

    it('is there when the user comes back, also after a reload', async () => {
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR')
      unmount()

      open(asking).unmount()
      await reloadDrafts()
      open(asking)
      expect(box()).toHaveValue('EUR')
      expect(screen.getByRole('button', { name: 'Send answer' })).toBeEnabled()
    })

    it('is there when the brief arrived while the user was away: it is the same conversation', async () => {
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'Also add a logout button')
      unmount()

      const answered = messages.slice(0, 2)
      open({ ...asking, refine_messages: answered, brief: '# Brief', brief_state: createBriefState() })
      expect(box()).toHaveAttribute('placeholder', 'Ask for changes to the brief…')
      expect(box()).toHaveValue('Also add a logout button')
    })

    it('does not show up in another spec', async () => {
      server.use(http.get('*/api/specs/spec-2/attachments', () => HttpResponse.json([])))
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR')
      unmount()

      open({ ...asking, id: 'spec-2' })
      expect(box()).toHaveValue('')
    })

    it('is gone once the user deletes it', async () => {
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR')
      await user.clear(box())
      unmount()

      open(asking)
      expect(box()).toHaveValue('')
    })

    it('is gone when the server accepts it after the user left', async () => {
      const held = holdFeedback()
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR{Enter}')
      await waitFor(() => expect(held.requests).toBe(1))
      unmount()
      expect(draft()).toBe('EUR')

      held.accept()
      await waitFor(() => expect(draft()).toBeUndefined())
      open(asking)
      expect(box()).toHaveValue('')
    })

    it('stays, and the reason shows, when the server refuses it after the user left', async () => {
      const held = holdFeedback()
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR{Enter}')
      await waitFor(() => expect(held.requests).toBe(1))
      unmount()

      held.refuse('The agent is still thinking.')
      await waitFor(() => expect(toast.error).toHaveBeenCalledWith('The agent is still thinking.'))
      open(asking)
      expect(box()).toHaveValue('EUR')
      expect(box()).not.toHaveAttribute('readonly')
    })

    it('is still on its way when the user comes back before the answer: not changed nor sent again', async () => {
      const held = holdFeedback()
      const { user, open } = setup()
      const { unmount } = open(asking)
      await user.type(box(), 'EUR{Enter}')
      await waitFor(() => expect(held.requests).toBe(1))
      unmount()

      open(asking)
      expect(box()).toHaveAttribute('readonly')
      expect(screen.getByRole('button', { name: 'Add files' })).toBeDisabled()
      await user.type(box(), ' or USD{Enter}')
      expect(box()).toHaveValue('EUR')

      held.accept()
      await waitFor(() => expect(box()).toHaveValue(''))
      await waitFor(() => expect(box()).not.toHaveAttribute('readonly'))
      expect(held.requests).toBe(1)
    })

    // The box locks a moment after Send is pressed.
    it('keeps what was typed after Send was pressed', async () => {
      const held = holdFeedback()
      const { user, open } = setup()
      open(asking)
      await user.type(box(), 'EUR{Enter}')
      fireEvent.change(box(), { target: { value: 'EUR and' } })

      held.accept()
      await waitFor(() => expect(box()).toHaveValue('and'))
    })
  })
})
