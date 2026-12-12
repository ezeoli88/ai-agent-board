import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { server } from '@/test/msw-server'
import { createMockGeneratedTask, createMockSpec, createMockValidation } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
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
})
