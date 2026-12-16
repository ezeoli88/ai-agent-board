import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { server } from '@/test/msw-server'
import { createMockGeneratedTask, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import type { Spec } from '../../../types'
import { GenerateStage } from '../generate-stage'
import type { StageTab } from '../stage-panes'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function latestEventSource() {
  const instances = (EventSource as unknown as {
    instances: { simulateOpen: () => void; simulateMessage: (t: string, d: string) => void }[]
  }).instances
  return instances[instances.length - 1]
}

const base = { stage: 'generate' as const, brief: '# Brief', brief_confirmed_at: '2026-12-11T10:00:00Z' }

/** The stage with its tab state, which lives in the panel around it. */
function Stage({ spec }: { spec: Spec }) {
  const [tab, setTab] = useState<StageTab>('document')
  return <GenerateStage spec={spec} tab={tab} onTabChange={setTab} />
}

const specPane = () => screen.getByRole('tabpanel', { name: /^Spec/ })

describe('GenerateStage', () => {
  it('offers Write spec when ready and POSTs /generate', async () => {
    let generated = false
    server.use(
      http.post('*/api/specs/spec-1/generate', () => {
        generated = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'ready' })} />)

    expect(screen.getByText('Ready to write the spec')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Write spec' }))
    await waitFor(() => expect(generated).toBe(true))
  })

  it('shows progress and the run log while generating', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'generating' })} />)

    expect(screen.getByText('Writing the spec and its tasks…')).toBeInTheDocument()
    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('log', JSON.stringify({ id: 'l1', level: 'agent', message: 'Writing tasks', timestamp: '2026-12-11T10:00:00Z' }))
    })
    expect(screen.getByText('Writing tasks')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Write spec' })).not.toBeInTheDocument()
  })

  it('failed shows the reason from the stream and Retry POSTs /generate', async () => {
    let generated = false
    server.use(
      http.post('*/api/specs/spec-1/generate', () => {
        generated = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'failed' })} />)

    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('error', JSON.stringify({ message: 'Generated tasks were invalid' }))
    })
    expect(within(specPane()).getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.getByText('Generated tasks were invalid')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(generated).toBe(true))
  })

  it('cancelled shows Stopped and Retry', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'cancelled' })} />)

    expect(within(specPane()).getByText('Stopped')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it('shows the previous version only with spec text and tasks', () => {
    const { unmount } = renderWithProviders(
      <Stage spec={createMockSpec({ ...base, status: 'ready', draft_spec: '# Old spec' })} />,
    )
    expect(screen.queryByText('Previous version')).not.toBeInTheDocument()
    unmount()

    renderWithProviders(
      <Stage
        spec={createMockSpec({
          ...base,
          status: 'ready',
          draft_spec: '# Old spec',
          generated_tasks: [createMockGeneratedTask({ title: 'Old task' })],
        })}
      />,
    )
    expect(screen.getByText('Previous version')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Old spec' })).toBeInTheDocument()
    expect(screen.getByText('Old task')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Edit' })).not.toBeInTheDocument()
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

  it('has the chat in one pane, and the confirmed brief above the run in the other', () => {
    renderWithProviders(<Stage spec={createMockSpec({ ...base, status: 'ready' })} />)

    const chat = screen.getByRole('tabpanel', { name: 'Chat' })
    const document = screen.getByRole('tabpanel', { name: /^Spec/ })
    expect(within(chat).getByLabelText('Ask for changes')).toBeInTheDocument()
    const brief = within(document).getByRole('button', { name: /confirmed brief/i })
    expect(brief).toHaveAttribute('aria-expanded', 'false')
    expect(brief.compareDocumentPosition(within(document).getByRole('button', { name: 'Write spec' }))).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    )
  })
})
