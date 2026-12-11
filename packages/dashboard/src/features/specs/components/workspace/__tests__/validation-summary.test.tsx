import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec, createMockValidation } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { ValidationSummary } from '../validation-summary'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const gap = { id: 'V001', kind: 'missing' as const, artifact: 'tasks' as const, description: 'No task for login' }
const base = { stage: 'validate' as const, status: 'ready' as const }

describe('ValidationSummary', () => {
  beforeEach(() => vi.mocked(toast.error).mockClear())

  it('offers Validate when not validated', () => {
    renderWithProviders(<ValidationSummary spec={createMockSpec({ ...base })} />)
    expect(screen.getByText('Not validated yet.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Validate' })).toBeInTheDocument()
  })

  it('posts /validate from a stale validation', async () => {
    let called = 0
    server.use(
      http.post('*/api/specs/spec-1/validate', () => {
        called++
        return HttpResponse.json({ status: 'generating' })
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation({ stale: true }) })} />,
    )
    expect(screen.getByText('The spec changed since the last validation.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Validate again' }))
    await waitFor(() => expect(called).toBe(1))
  })

  it('renders coverage, the gap line and the covered list', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary
        spec={createMockSpec({
          ...base,
          validation: createMockValidation({ coverage: 80, gaps: [gap], covered: ['US-1', 'US-2'] }),
        })}
      />,
    )
    expect(screen.getByText('Coverage 80%')).toBeInTheDocument()
    expect(screen.getByText('V001 · Missing · Tasks — No task for login')).toBeInTheDocument()
    expect(screen.getByText('Or ask for changes in the chat to close the gaps.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /Covered \(2\)/ }))
    expect(screen.getByText('US-2')).toBeInTheDocument()
  })

  it('lists an item the agent repeated twice, without a duplicate key', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {})
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary
        spec={createMockSpec({ ...base, validation: createMockValidation({ covered: ['US-1', 'US-1'] }) })}
      />,
    )
    await user.click(screen.getByRole('button', { name: /Covered \(2\)/ }))
    expect(screen.getAllByText('US-1')).toHaveLength(2)
    const duplicateKeyWarnings = consoleError.mock.calls.filter((args) => String(args[0]).includes('same key'))
    consoleError.mockRestore()
    expect(duplicateKeyWarnings).toEqual([])
  })

  it('Send anyway posts the override and disappears once overridden', async () => {
    let called = 0
    server.use(
      http.post('*/api/specs/spec-1/override-validation', () => {
        called++
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    const validation = createMockValidation({ gaps: [gap] })
    const { rerender } = renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Send anyway' }))
    await waitFor(() => expect(called).toBe(1))
    rerender(
      <ValidationSummary
        spec={createMockSpec({ ...base, validation, validation_override: { iteration: 1, at: 'x' } })}
      />,
    )
    expect(screen.queryByRole('button', { name: 'Send anyway' })).not.toBeInTheDocument()
    expect(screen.getByText('You chose to send with 1 gap(s).')).toBeInTheDocument()
  })

  it('toasts the server message when the override fails', async () => {
    server.use(
      http.post('*/api/specs/spec-1/override-validation', () =>
        HttpResponse.json({ message: 'Nothing to override.' }, { status: 400 }),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation({ gaps: [gap] }) })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Send anyway' }))
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Nothing to override.'))
  })

  it('shows a disabled Send to Tasks with a description when there are no gaps', () => {
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    expect(screen.getByText('No gaps found.')).toBeInTheDocument()
    const button = screen.getByRole('button', { name: 'Send to Tasks' })
    expect(button).toBeDisabled()
    expect(button).toHaveAccessibleDescription('Arrives in the next phase.')
  })
})
