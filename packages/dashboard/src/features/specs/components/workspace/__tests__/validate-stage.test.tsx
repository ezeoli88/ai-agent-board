import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { specsApi } from '@/lib/api-client'
import { server } from '@/test/msw-server'
import { createMockGeneratedTask, createMockSpec, createMockValidation } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useSpec } from '../../../hooks/use-spec'
import type { Spec } from '../../../types'
import { ValidateStage } from '../validate-stage'
import type { StageTab } from '../stage-panes'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function latestEventSource() {
  const instances = (EventSource as unknown as {
    instances: { simulateOpen: () => void; simulateMessage: (t: string, d: string) => void }[]
  }).instances
  return instances[instances.length - 1]
}

const base = {
  stage: 'validate' as const,
  brief: '# Brief',
  brief_confirmed_at: '2026-12-11T10:00:00Z',
  draft_spec: '# Generated spec',
  generated_tasks: [createMockGeneratedTask({ title: 'Task one' }), createMockGeneratedTask({ id: 'T002', title: 'Task two' })],
}

/** The stage with its tab state, which lives in the panel around it. */
function Stage({ spec }: { spec: Spec }) {
  const [tab, setTab] = useState<StageTab>('document')
  return <ValidateStage spec={spec} tab={tab} onTabChange={setTab} />
}

const specPane = () => screen.getByRole('tabpanel', { name: /^Spec/ })

describe('ValidateStage', () => {
  it('shows progress and the run log while validating, with the spec locked', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'generating' })} />)

    expect(screen.getByText('Checking the spec and tasks against the brief…')).toBeInTheDocument()
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('log', JSON.stringify({ id: 'l1', level: 'agent', message: 'Checking US-1', timestamp: '2026-12-11T10:00:00Z' }))
    })
    expect(screen.getByText('Checking US-1')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Edit' })).not.toBeInTheDocument()
  })

  it('ready shows the validation summary, the spec document and the task count', () => {
    renderWithProviders(
      <Stage spec={createMockSpec({ ...base, status: 'ready', validation: createMockValidation({ coverage: 88 }) })} />,
    )

    expect(screen.getByText('Coverage 88%')).toBeInTheDocument()
    expect(screen.getByText('Spec document')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Generated spec' })).toBeInTheDocument()
    expect(screen.getByText('Tasks (2)')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Edit' })).toBeInTheDocument()
  })

  it('a stale validation offers Check gaps again, which POSTs /validate', async () => {
    let validated = false
    server.use(
      http.post('*/api/specs/spec-1/validate', () => {
        validated = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <Stage spec={createMockSpec({ ...base, status: 'ready', validation: createMockValidation({ stale: true }) })} />,
    )

    await user.click(screen.getByRole('button', { name: 'Check gaps again' }))
    await waitFor(() => expect(validated).toBe(true))
  })

  it('failed shows the stream reason and Retry POSTs /validate', async () => {
    let validated = false
    server.use(
      http.post('*/api/specs/spec-1/validate', () => {
        validated = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'failed' })} />)

    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('error', JSON.stringify({ message: 'Validation output was invalid' }))
    })
    expect(within(specPane()).getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.getByText('Validation output was invalid')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(validated).toBe(true))
  })

  it('cancelled shows Stopped and Retry', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'cancelled' })} />)

    expect(within(specPane()).getByText('Stopped')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it('marks the tab of the spec when it waits for the user, and the chat opens it', async () => {
    const user = userEvent.setup()
    const { rerender } = renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'generating' })} />)
    await user.click(screen.getByRole('tab', { name: 'Chat' }))
    expect(screen.getByRole('tab', { name: 'Spec' })).toBeInTheDocument()

    rerender(<Stage spec={createMockSpec({ ...base, status: 'failed' })} />)
    expect(screen.getByRole('tab', { name: 'Chat' })).toHaveAttribute('aria-selected', 'true')
    await user.click(screen.getByRole('button', { name: 'Open the spec' }))
    expect(screen.getByRole('tab', { name: 'Spec Your turn' })).toHaveAttribute('aria-selected', 'true')
  })

  it('has the chat in one pane, and the confirmed brief above the spec in the other', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'ready' })} />)

    const chat = screen.getByRole('tabpanel', { name: 'Chat' })
    const document = screen.getByRole('tabpanel', { name: /^Spec/ })
    expect(within(chat).getByLabelText('Ask for changes')).toBeInTheDocument()
    const brief = within(document).getByRole('button', { name: /confirmed brief/i })
    expect(brief).toHaveAttribute('aria-expanded', 'false')
    expect(brief.compareDocumentPosition(within(document).getByRole('heading', { name: 'Generated spec' }))).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    )
  })

  describe('with an edit of the spec open', () => {
    const REASON = 'Save or cancel your edit of the spec first.'
    const ready = createMockSpec({ ...base, status: 'ready', validation: createMockValidation() })
    const gap = { id: 'V001', kind: 'missing', artifact: 'tasks', description: 'No test' } as const

    const chatBox = () => screen.getByRole('textbox', { name: 'Ask for changes' })
    const send = () => screen.getByRole('button', { name: 'Send message' })

    async function openEditor(user: ReturnType<typeof userEvent.setup>) {
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      return screen.getByRole('textbox', { name: 'Spec text' })
    }

    it.each<[string, Spec]>([
      ['Start coding', ready],
      ['Check gaps', { ...ready, validation: null }],
      ['Check gaps again', { ...ready, validation: createMockValidation({ stale: true }) }],
      ['Retry', { ...ready, status: 'failed' }],
      ['Edit brief', ready],
    ])('blocks %s and says why, only while there are unsaved changes', async (name, spec) => {
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={spec} />)
      const action = () => screen.getByRole('button', { name })
      const editor = await openEditor(user)
      expect(action()).toBeEnabled()
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()

      await user.type(editor, ' edited')
      expect(action()).toBeDisabled()
      expect(action()).toHaveAccessibleDescription(REASON)

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(action()).toBeEnabled()
      expect(action()).not.toHaveAccessibleDescription()
      expect(screen.queryByText(REASON)).not.toBeInTheDocument()
    })

    // It changes neither the spec nor its stage.
    it('does not block Accept gaps', async () => {
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={{ ...ready, validation: createMockValidation({ gaps: [gap] }) }} />)
      await user.type(await openEditor(user), ' edited')
      expect(screen.getByRole('button', { name: 'Accept gaps' })).toBeEnabled()
    })

    it('holds the chat message back, and keeps it, until the edit is closed', async () => {
      const sendFeedback = vi.spyOn(specsApi, 'sendFeedback').mockResolvedValue({ status: 'agent_resumed' })
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={ready} />)
      await user.type(chatBox(), 'Split T002')
      const editor = await openEditor(user)
      expect(send()).toBeEnabled()

      await user.type(editor, ' edited')
      expect(send()).toBeDisabled()
      expect(send()).toHaveAccessibleDescription(REASON)
      expect(chatBox()).toHaveAccessibleDescription(REASON)
      await user.type(chatBox(), ' too{Enter}')
      expect(sendFeedback).not.toHaveBeenCalled()
      expect(chatBox()).toHaveValue('Split T002 too')

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      await user.type(chatBox(), '{Enter}')
      await waitFor(() => expect(sendFeedback).toHaveBeenCalledWith('spec-1', 'Split T002 too'))
    })

    it('unblocks once the edit is saved', async () => {
      server.use(http.patch('*/api/specs/spec-1', () => HttpResponse.json(ready)))
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<Stage spec={ready} />)
      await user.type(await openEditor(user), ' edited')
      await user.click(screen.getByRole('button', { name: 'Save' }))
      await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Spec text' })).not.toBeInTheDocument())

      rerender(
        <Stage
          spec={{
            ...ready,
            final_spec: `${base.draft_spec} edited`,
            validation: createMockValidation({ stale: true }),
          }}
        />,
      )
      expect(screen.getByRole('heading', { name: 'Generated spec edited' })).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Check gaps again' })).toBeEnabled()
    })

    it('keeps it when the user goes to the chat tab and back', async () => {
      const user = userEvent.setup()
      renderWithProviders(<Stage spec={ready} />)
      await user.type(await openEditor(user), ' edited')
      await user.click(screen.getByRole('tab', { name: 'Chat' }))
      await user.click(screen.getByRole('tab', { name: /^Spec/ }))
      expect(screen.getByRole('textbox', { name: 'Spec text' })).toHaveValue(`${base.draft_spec} edited`)
    })
  })

  // The editor goes away with the stage, so it takes no text that could not be saved.
  describe('while a request that leaves the stage is on its way', () => {
    const ready = createMockSpec({ ...base, status: 'ready', validation: createMockValidation() })
    const editor = () => screen.getByRole('textbox', { name: 'Spec text' })
    const edit = () => screen.getByRole('button', { name: 'Edit' })

    type User = ReturnType<typeof userEvent.setup>
    const startCoding = (user: User) => user.click(screen.getByRole('button', { name: 'Start coding' }))
    const askForChanges = (user: User) =>
      user.type(screen.getByRole('textbox', { name: 'Ask for changes' }), 'Split T002{Enter}')
    const editBrief = async (user: User) => {
      await user.click(screen.getByRole('button', { name: 'Edit brief' }))
      const dialog = await screen.findByRole('alertdialog')
      await user.click(within(dialog).getByRole('button', { name: 'Edit brief' }))
    }

    /** The stage with the spec from the server, until the spec is in another one. */
    function LoadedStage() {
      const { data } = useSpec('spec-1')
      if (!data) return null
      return data.stage === 'validate' ? <Stage spec={data} /> : <p>Next stage</p>
    }

    /** The request of `path` and the refetch after it each wait until the test ends them. */
    function holdRequest(path: string, respond: () => Response) {
      let endRequest = () => {}
      let endRefetch = () => {}
      const request = new Promise<void>((resolve) => (endRequest = resolve))
      const refetch = new Promise<void>((resolve) => (endRefetch = resolve))
      const held = { refetches: -1, endRequest: () => endRequest(), endRefetch: () => endRefetch() }
      server.use(
        http.get('*/api/specs/spec-1', async () => {
          if (++held.refetches === 0) return HttpResponse.json(ready)
          await refetch
          return HttpResponse.json({ ...ready, stage: 'sent' })
        }),
        http.post(`*/api/specs/spec-1/${path}`, async () => {
          await request
          return respond()
        }),
      )
      return held
    }

    it.each<[string, string, (user: User) => Promise<void>]>([
      ['Start coding', 'send', startCoding],
      ['a chat message', 'feedback', askForChanges],
      ['Edit brief', 'reopen-brief', editBrief],
    ])('%s locks an open editor until the next stage is on screen', async (_, path, act) => {
      const held = holdRequest(path, () => HttpResponse.json({}))
      const user = userEvent.setup()
      renderWithProviders(<LoadedStage />)
      await user.click(await screen.findByRole('button', { name: 'Edit' }))
      expect(editor()).not.toHaveAttribute('readonly')

      await act(user)
      await waitFor(() => expect(editor()).toHaveAttribute('readonly'))
      await user.type(editor(), ' lost?')
      expect(editor()).toHaveValue(base.draft_spec)

      held.endRequest()
      await waitFor(() => expect(held.refetches).toBe(1))
      expect(editor()).toHaveAttribute('readonly')

      held.endRefetch()
      expect(await screen.findByText('Next stage')).toBeInTheDocument()
    })

    it.each<[string, string, (user: User) => Promise<void>]>([
      ['Start coding', 'send', startCoding],
      ['a chat message', 'feedback', askForChanges],
      ['Edit brief', 'reopen-brief', editBrief],
    ])('%s keeps the editor closed, and gives it back when the server refuses', async (_, path, act) => {
      const held = holdRequest(path, () => HttpResponse.json({ message: 'No' }, { status: 409 }))
      const user = userEvent.setup()
      renderWithProviders(<LoadedStage />)
      await screen.findByRole('button', { name: 'Edit' })

      await act(user)
      await waitFor(() => expect(edit()).toBeDisabled())

      held.endRequest()
      await waitFor(() => expect(edit()).toBeEnabled())
      await user.click(edit())
      await user.type(editor(), ' edited')
      expect(editor()).toHaveValue(`${base.draft_spec} edited`)
    })
  })
})
