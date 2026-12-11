import { beforeAll, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { RefineStage } from '../refine-stage'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function latestEventSource() {
  const instances = (EventSource as unknown as {
    instances: { simulateOpen: () => void; simulateMessage: (t: string, d: string) => void }[]
  }).instances
  return instances[instances.length - 1]
}

describe('RefineStage', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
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
    await user.click(screen.getByRole('button', { name: /start refining/i }))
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
          refine_messages: [{ role: 'agent', content: 'Q?', at: '2026-12-11T09:00:00Z' }],
        })}
      />,
    )
    expect(screen.getByRole('heading', { name: /brief checklist/i })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: /attachments/i })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /confirm brief/i })).toBeInTheDocument()
    expect(await screen.findByPlaceholderText('Answer the agent…')).toBeInTheDocument()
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
})
