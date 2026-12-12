import { beforeAll, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { act } from '@testing-library/react'
import { server } from '@/test/msw-server'
import { createMockGeneratedTask, createMockSpec, createMockValidation } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { ValidateStage } from '../validate-stage'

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

describe('ValidateStage', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })

  it('shows progress and the run log while validating, with the spec locked', () => {
    renderWithProviders(<ValidateStage spec={createMockSpec({ ...base, status: 'generating' })} />)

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
      <ValidateStage spec={createMockSpec({ ...base, status: 'ready', validation: createMockValidation({ coverage: 88 }) })} />,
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
      <ValidateStage spec={createMockSpec({ ...base, status: 'ready', validation: createMockValidation({ stale: true }) })} />,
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
    renderWithProviders(<ValidateStage spec={createMockSpec({ ...base, status: 'failed' })} />)

    act(() => {
      const es = latestEventSource()
      es.simulateOpen()
      es.simulateMessage('error', JSON.stringify({ message: 'Validation output was invalid' }))
    })
    expect(screen.getByText('Agent run failed')).toBeInTheDocument()
    expect(screen.getByText('Validation output was invalid')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(validated).toBe(true))
  })

  it('cancelled shows Stopped and Retry', () => {
    renderWithProviders(<ValidateStage spec={createMockSpec({ ...base, status: 'cancelled' })} />)

    expect(screen.getByText('Stopped')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it('has the confirmed brief and the adjust chat in the aside', () => {
    renderWithProviders(<ValidateStage spec={createMockSpec({ ...base, status: 'ready' })} />)

    expect(screen.getByRole('button', { name: /confirmed brief/i })).toBeInTheDocument()
    expect(screen.getByLabelText('Ask for changes')).toBeInTheDocument()
  })
})
