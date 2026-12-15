import { useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { specsApi } from '@/lib/api-client'
import { server } from '@/test/msw-server'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import type { Spec } from '../../../types'
import { RefineStage } from '../refine-stage'
import type { StageTab } from '../stage-panes'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function latestEventSource() {
  const instances = (EventSource as unknown as {
    instances: { simulateOpen: () => void; simulateMessage: (t: string, d: string) => void }[]
  }).instances
  return instances[instances.length - 1]
}

const asked = [{ role: 'agent' as const, content: 'Q?', at: '2026-12-11T09:00:00Z' }]
/** How a conversation ends that led to a brief. */
const answered = [...asked, { role: 'user' as const, content: 'A', at: '2026-12-11T09:01:00Z' }]

/** The stage with its tab state, which lives in the panel around it. */
function Stage({ spec }: { spec: Spec }) {
  const [tab, setTab] = useState<StageTab>('chat')
  return <RefineStage spec={spec} tab={tab} onTabChange={setTab} />
}

const chatPane = () => screen.getByRole('tabpanel', { name: 'Chat' })
const briefPane = () => screen.getByRole('tabpanel', { name: /^Brief/ })

describe('RefineStage', () => {
  // Handlers are reset after every test.
  beforeEach(() => {
    server.use(http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])))
  })

  it('starts refining a spec that was never started', async () => {
    let refined = false
    server.use(
      http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])),
      http.post('*/api/specs/spec-1/refine', () => {
        refined = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Stage spec={createMockSpec({ status: 'draft' })} />)
    await user.click(screen.getByRole('button', { name: 'Clarify idea' }))
    await waitFor(() => expect(refined).toBe(true))
  })

  it('offers Retry on failure', async () => {
    let refined = false
    server.use(
      http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])),
      http.post('*/api/specs/spec-1/refine', () => {
        refined = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Stage spec={createMockSpec({ status: 'failed', refine_messages: [{ role: 'agent', content: 'Q?', at: '2026-12-11T09:00:00Z' }] })} />)
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /retry/i }))
    await waitFor(() => expect(refined).toBe(true))
  })

  it.each<[string, Spec['status']]>([
    ['Clarify idea', 'draft'],
    ['Retry', 'failed'],
    ['Retry', 'cancelled'],
  ])('%s waits for an upload, and an upload waits for it (%s)', async (name, status) => {
    const refine = vi.spyOn(specsApi, 'refine').mockReturnValue(new Promise(() => {}))
    let failUpload = () => {}
    vi.spyOn(specsApi, 'uploadAttachments').mockReturnValue(
      new Promise((_, reject) => (failUpload = () => reject(new Error('Disk full')))),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <Stage spec={createMockSpec({ status, refine_messages: status === 'draft' ? [] : answered })} />,
    )
    const start = screen.getByRole('button', { name })
    await user.upload(document.querySelector<HTMLInputElement>('input[type="file"]')!, new File(['x'], 'notes.md'))
    await waitFor(() => expect(start).toBeDisabled())

    failUpload()
    await waitFor(() => expect(start).toBeEnabled())
    expect(screen.getByRole('button', { name: 'Add files' })).toBeEnabled()
    await user.click(start)
    await waitFor(() => expect(refine).toHaveBeenCalledOnce())
    expect(screen.getByRole('button', { name: 'Add files' })).toBeDisabled()
  })

  it('puts Not started and Retry next to the answer box, out of the part that scrolls', () => {
    const { rerender } = renderWithProviders(<Stage spec={createMockSpec({ status: 'draft' })} />)
    const messages = screen.getByRole('region', { name: 'Chat messages' })
    for (const [status, text, action] of [
      ['draft', 'Not started', 'Clarify idea'],
      ['failed', 'Agent run failed', 'Retry'],
      ['cancelled', 'Stopped', 'Retry'],
    ] as const) {
      rerender(<Stage spec={createMockSpec({ status, refine_messages: status === 'draft' ? [] : answered })} />)
      expect(within(chatPane()).getByText(text)).toBeInTheDocument()
      const button = within(chatPane()).getByRole('button', { name: action })
      expect(messages).not.toContainElement(button)
      expect(messages.compareDocumentPosition(button)).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
    }
  })

  it('shows the checklist next to the chat until there is a brief', () => {
    const spec = createMockSpec({
      status: 'ready',
      brief_state: createBriefState({ constraints: 'ambiguous' }),
      refine_messages: asked,
    })
    renderWithProviders(<Stage spec={spec} />)
    expect(within(briefPane()).getByRole('heading', { name: 'Brief checklist' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Confirm and write spec' })).not.toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Brief' })).toBeInTheDocument()
  })

  describe('when the brief is ready', () => {
    const asking = createMockSpec({ status: 'ready', refine_messages: asked })
    const briefReady: Spec = { ...asking, refine_messages: answered, brief: '# Brief', brief_state: createBriefState() }
    const finding = { file: 'notes.md', kind: 'api_key', excerpt: 'sk-live-abc…', action: 'redact' }

    it('shows it in place of the checklist', () => {
      renderWithProviders(<Stage spec={briefReady} />)
      expect(within(briefPane()).getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
      expect(within(briefPane()).getByRole('button', { name: 'Confirm and write spec' })).toBeEnabled()
      expect(screen.queryByRole('heading', { name: 'Brief checklist' })).not.toBeInTheDocument()
      expect(within(chatPane()).getByPlaceholderText('Ask for changes to the brief…')).toBeInTheDocument()
    })

    it('leaves the chat as it was, with the answer the user was writing', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<Stage spec={asking} />)
      const messages = screen.getByRole('region', { name: 'Chat messages' })
      await user.type(screen.getByRole('textbox', { name: 'Your answer' }), 'Also add')

      rerender(<Stage spec={briefReady} />)
      expect(screen.getByRole('region', { name: 'Chat messages' })).toBe(messages)
      expect(screen.getByRole('textbox', { name: 'Your answer' })).toHaveValue('Also add')
    })

    it('does not change the tab, but marks it, and the note in the chat opens it', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<Stage spec={asking} />)
      rerender(<Stage spec={briefReady} />)
      expect(screen.getByRole('tab', { name: 'Chat' })).toHaveAttribute('aria-selected', 'true')

      await user.click(within(chatPane()).getByRole('button', { name: 'Open the brief' }))
      expect(screen.getByRole('tab', { name: 'Brief Ready' })).toHaveAttribute('aria-selected', 'true')
    })

    it('still shows the security warnings', () => {
      const brief_state = { ...createBriefState(), security_findings: [finding] }
      renderWithProviders(<Stage spec={{ ...briefReady, brief_state }} />)
      expect(within(briefPane()).getByRole('heading', { name: 'Security warnings' })).toBeInTheDocument()
      expect(within(briefPane()).getByText('notes.md')).toBeInTheDocument()
    })

    it('stays there when the agent asks a question about it, and the chat is where to go on', () => {
      renderWithProviders(<Stage spec={{ ...briefReady, refine_messages: [...answered, ...asked] }} />)
      expect(within(briefPane()).getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
      expect(within(briefPane()).getByRole('button', { name: 'Confirm and write spec' })).toBeDisabled()
      expect(screen.getByRole('tab', { name: 'Brief' })).toBeInTheDocument()
      expect(screen.queryByText(/^The brief is ready\./)).not.toBeInTheDocument()
      expect(within(chatPane()).getByPlaceholderText('Answer the agent…')).toBeEnabled()
    })

    it('stays on the right with its actions disabled while the agent reworks it', () => {
      renderWithProviders(<Stage spec={{ ...briefReady, status: 'generating' }} />)
      expect(within(briefPane()).getByRole('heading', { name: 'Brief' })).toBeInTheDocument()
      expect(within(briefPane()).getByRole('button', { name: 'Edit' })).toBeDisabled()
      expect(within(briefPane()).getByRole('button', { name: 'Confirm and write spec' })).toBeDisabled()
      expect(screen.queryByText(/^The brief is ready\./)).not.toBeInTheDocument()
      expect(screen.getByRole('tab', { name: 'Brief' })).toBeInTheDocument()
    })
  })

  it.each<[string, Partial<Spec>]>([
    ['before the brief is ready', {}],
    ['when the brief is ready', { brief: '# Brief', brief_state: createBriefState() }],
  ])('adds files from the chat %s', (_, brief) => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'ready', refine_messages: answered, ...brief })} />)
    expect(within(chatPane()).getByRole('button', { name: 'Add files' })).toBeEnabled()
    expect(within(briefPane()).queryByRole('button', { name: 'Add files' })).not.toBeInTheDocument()
  })

  it('shows the live agent output while the agent runs', () => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'generating', refine_messages: answered })} />)
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage(
        'log',
        JSON.stringify({ level: 'info', message: 'Tool: Read: package.json', timestamp: '2026-12-11T10:00:00Z' }),
      )
    })
    const output = screen.getByRole('list', { name: 'Agent output' })
    expect(within(output).getByText('Tool: Read: package.json')).toBeInTheDocument()
  })

  it('has no agent output once the run is over', () => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'ready', refine_messages: answered })} />)
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      // The stream replays the latest run's log even when the run is over.
      es.simulateMessage(
        'log',
        JSON.stringify({ level: 'info', message: 'Tool: Read: package.json', timestamp: '2026-12-11T10:00:00Z' }),
      )
    })
    expect(screen.queryByRole('list', { name: 'Agent output' })).not.toBeInTheDocument()
    expect(screen.queryByText('Tool: Read: package.json')).not.toBeInTheDocument()
  })

  it('invalidates the spec queries when the stream reports completion', async () => {
    server.use(http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])))
    const { queryClient } = renderWithProviders(
      <Stage spec={createMockSpec({ status: 'generating' })} />,
    )
    const spy = vi.spyOn(queryClient, 'invalidateQueries')
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('complete', JSON.stringify({}))
    })
    expect(spy).toHaveBeenCalledWith({ queryKey: ['specs', 'detail', 'spec-1'] })
    expect(spy).toHaveBeenCalledWith({ queryKey: ['specs', 'list'] })
  })

  it('shows why the run failed when the stream reports an error', () => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'failed', refine_messages: answered })} />)
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage(
        'error',
        JSON.stringify({ message: 'Refine output was invalid: missing REFINE_STATE block' }),
      )
    })
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.getByText('Refine output was invalid: missing REFINE_STATE block')).toBeInTheDocument()
  })

  it('keeps the plain failure text when no error is known', () => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'failed', refine_messages: answered })} />)
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.queryByText(/refine output was invalid/i)).not.toBeInTheDocument()
  })

  it('shows the earlier spec text of a legacy spec in a collapsed panel', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <Stage spec={createMockSpec({ status: 'ready', draft_spec: '# Legacy spec\n\nOld text' })} />,
    )
    const toggle = screen.getByRole('button', { name: /previous spec/i })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await user.click(toggle)
    expect(screen.getByRole('heading', { name: 'Legacy spec' })).toBeInTheDocument()
  })

  it('has no previous spec panel without earlier spec text', () => {
    renderWithProviders(<Stage spec={createMockSpec({ status: 'draft' })} />)
    expect(screen.queryByRole('button', { name: /previous spec/i })).not.toBeInTheDocument()
  })

  describe('with an edit of the brief open', () => {
    const REASON = 'Save or cancel your edit of the brief first.'
    const ready = createMockSpec({
      status: 'ready',
      refine_messages: answered,
      brief: '# Brief',
      brief_state: createBriefState(),
    })

    const chatBox = () => screen.getByRole('textbox', { name: 'Your answer' })
    const send = () => screen.getByRole('button', { name: 'Send answer' })
    const editor = () => screen.getByRole('textbox', { name: 'Brief' })

    /** Opens the editor and adds to its text. */
    async function editBrief(user: ReturnType<typeof userEvent.setup>) {
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      await user.type(editor(), ' edited')
    }

    it('holds the chat message back, and keeps it, until the edit is closed', async () => {
      const sendFeedback = vi.spyOn(specsApi, 'sendFeedback').mockResolvedValue({ status: 'agent_resumed' })
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={ready} />)
      await user.type(chatBox(), 'Use Stripe')
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      // Open, but nothing to lose.
      expect(send()).toBeEnabled()
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()

      await user.type(editor(), ' edited')
      expect(send()).toBeDisabled()
      expect(send()).toHaveAccessibleDescription(REASON)
      expect(chatBox()).toHaveAccessibleDescription(REASON)
      await user.type(chatBox(), ' please{Enter}')
      expect(sendFeedback).not.toHaveBeenCalled()
      expect(chatBox()).toHaveValue('Use Stripe please')

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()
      await user.type(chatBox(), '{Enter}')
      await waitFor(() => expect(sendFeedback).toHaveBeenCalledWith('spec-1', 'Use Stripe please'))
    })

    it.each<Spec['status']>(['failed', 'cancelled'])('blocks Retry of a %s run and says why', async (status) => {
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={{ ...ready, status }} />)
      const retry = () => screen.getByRole('button', { name: 'Retry' })
      expect(retry()).toBeEnabled()

      await editBrief(user)
      expect(retry()).toBeDisabled()
      expect(retry()).toHaveAccessibleDescription(REASON)
      // One line for Retry and the answer box, which are next to each other.
      expect(screen.getAllByText(REASON)).toHaveLength(1)

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(retry()).toBeEnabled()
      expect(retry()).not.toHaveAccessibleDescription()
    })

    // The user opened the editor, sent a message, and wrote while the agent worked.
    it('can be saved when the agent answers with a question, and then the chat can be used', async () => {
      const saves: unknown[] = []
      const sendFeedback = vi.spyOn(specsApi, 'sendFeedback').mockResolvedValue({ status: 'agent_resumed' })
      server.use(
        http.put('*/api/specs/spec-1/brief', async ({ request }) => {
          saves.push(await request.json())
          return HttpResponse.json(ready)
        }),
      )
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<Stage spec={ready} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      rerender(<Stage spec={{ ...ready, status: 'generating' }} />)
      await user.type(editor(), ' edited')
      // The edit cannot be saved or cancelled until the run ends.
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()

      const asking: Spec = {
        ...ready,
        refine_messages: [...ready.refine_messages, { role: 'agent', content: 'Q2?', at: '2026-12-11T09:02:00Z' }],
      }
      rerender(<Stage spec={asking} />)
      expect(editor()).toHaveValue('# Brief edited')
      expect(send()).toHaveAccessibleDescription(REASON)
      expect(screen.getByRole('button', { name: 'Confirm and write spec' })).toBeDisabled()

      await user.click(screen.getByRole('button', { name: 'Save' }))
      await waitFor(() => expect(saves).toEqual([{ brief: '# Brief edited' }]))
      rerender(<Stage spec={{ ...asking, brief: '# Brief edited' }} />)
      expect(await screen.findByRole('heading', { name: 'Brief edited' })).toBeInTheDocument()
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()

      await user.type(chatBox(), 'EUR{Enter}')
      await waitFor(() => expect(sendFeedback).toHaveBeenCalledWith('spec-1', 'EUR'))
    })

    it('keeps it when the user goes to another tab and back', async () => {
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={ready} />)
      await editBrief(user)
      await user.click(screen.getByRole('tab', { name: /^Brief/ }))
      await user.click(screen.getByRole('tab', { name: 'Chat' }))
      expect(editor()).toHaveValue('# Brief edited')
    })
  })
})
