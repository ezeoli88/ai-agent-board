import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { server } from '@/test/msw-server'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { RefineStage } from '../refine-stage'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function latestEventSource() {
  const instances = (EventSource as unknown as {
    instances: { simulateOpen: () => void; simulateMessage: (t: string, d: string) => void }[]
  }).instances
  return instances[instances.length - 1]
}

const answered = [{ role: 'agent' as const, content: 'Q?', at: '2026-12-11T09:00:00Z' }]

describe('RefineStage', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })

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
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'draft' })} />)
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
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'failed', refine_messages: [{ role: 'agent', content: 'Q?', at: '2026-12-11T09:00:00Z' }] })} />)
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /retry/i }))
    await waitFor(() => expect(refined).toBe(true))
  })

  it('shows checklist, attachments and the proposed brief', async () => {
    server.use(http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])))
    renderWithProviders(
      <RefineStage
        spec={createMockSpec({
          status: 'ready',
          brief: '# Brief',
          brief_state: createBriefState(),
          refine_messages: [{ role: 'agent', content: 'Q?', at: '2026-12-11T09:00:00Z' }],
        })}
      />,
    )
    expect(screen.getByRole('heading', { name: /brief checklist/i })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: /attachments/i })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /confirm brief/i })).toBeInTheDocument()
    expect(await screen.findByPlaceholderText('Answer the agent…')).toBeInTheDocument()
  })

  it('shows the live agent output while the agent runs', () => {
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'generating', refine_messages: answered })} />)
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
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'ready', refine_messages: answered })} />)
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
      <RefineStage spec={createMockSpec({ status: 'generating' })} />,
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
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'failed', refine_messages: answered })} />)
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
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'failed', refine_messages: answered })} />)
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.queryByText(/refine output was invalid/i)).not.toBeInTheDocument()
  })

  it('shows the earlier spec text of a legacy spec in a collapsed panel', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <RefineStage spec={createMockSpec({ status: 'ready', draft_spec: '# Legacy spec\n\nOld text' })} />,
    )
    const toggle = screen.getByRole('button', { name: /previous spec/i })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await user.click(toggle)
    expect(screen.getByRole('heading', { name: 'Legacy spec' })).toBeInTheDocument()
  })

  it('has no previous spec panel without earlier spec text', () => {
    renderWithProviders(<RefineStage spec={createMockSpec({ status: 'draft' })} />)
    expect(screen.queryByRole('button', { name: /previous spec/i })).not.toBeInTheDocument()
  })
})
