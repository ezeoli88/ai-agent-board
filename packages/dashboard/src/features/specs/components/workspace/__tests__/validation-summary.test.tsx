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

  it('offers Check gaps when not checked', () => {
    renderWithProviders(<ValidationSummary spec={createMockSpec({ ...base })} />)
    expect(screen.getByText('Not checked for gaps yet.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Check gaps' })).toBeInTheDocument()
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
    expect(screen.getByText('The spec changed since the last check.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Check gaps again' }))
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

  it('Accept gaps posts the override and disappears once overridden', async () => {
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
    await user.click(screen.getByRole('button', { name: 'Accept gaps' }))
    await waitFor(() => expect(called).toBe(1))
    rerender(
      <ValidationSummary
        spec={createMockSpec({ ...base, validation, validation_override: { iteration: 1, at: 'x' } })}
      />,
    )
    expect(screen.queryByRole('button', { name: 'Accept gaps' })).not.toBeInTheDocument()
    expect(screen.getByText('You accepted 1 gap(s).')).toBeInTheDocument()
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
    await user.click(screen.getByRole('button', { name: 'Accept gaps' }))
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Nothing to override.'))
  })

  it('POSTs /send from an enabled Start coding and has no placeholder hint', async () => {
    let called = 0
    server.use(
      http.post('*/api/specs/spec-1/send', () => {
        called++
        return HttpResponse.json(createMockSpec({ ...base, stage: 'sent' }))
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    expect(screen.getByText('No gaps found.')).toBeInTheDocument()
    expect(screen.queryByText('Arrives in the next phase.')).not.toBeInTheDocument()
    const button = screen.getByRole('button', { name: 'Start coding' })
    expect(button).toBeEnabled()
    await user.click(button)
    await waitFor(() => expect(called).toBe(1))
  })

  it('disables the button while the send is pending', async () => {
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    server.use(
      http.post('*/api/specs/spec-1/send', async () => {
        await gate
        return HttpResponse.json(createMockSpec(base))
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Start coding' }))
    await waitFor(() => expect(screen.getByRole('button', { name: 'Start coding' })).toBeDisabled())
    release()
    await waitFor(() => expect(screen.getByRole('button', { name: 'Start coding' })).toBeEnabled())
  })

  const dirty = (n: number) => ({
    error: 'Conflict',
    message: 'Checkout is dirty',
    code: 'DIRTY_TREE',
    details: Array.from({ length: n }, (_, i) => ({ field: 'files', message: `src/file-${i + 1}.ts` })),
  })

  it('shows the dirty-tree box with the files on a 409 DIRTY_TREE', async () => {
    server.use(http.post('*/api/specs/spec-1/send', () => HttpResponse.json(dirty(2), { status: 409 })))
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Start coding' }))
    expect(
      await screen.findByText('Your checkout has uncommitted changes. Commit or stash them, then click Start coding again.'),
    ).toBeInTheDocument()
    expect(screen.getByText('src/file-1.ts')).toBeInTheDocument()
    expect(screen.getByText('src/file-2.ts')).toBeInTheDocument()
    expect(screen.queryByText(/and \d+ more/)).not.toBeInTheDocument()
    expect(toast.error).not.toHaveBeenCalled()
  })

  it('cuts the dirty files at 20 and says how many more', async () => {
    server.use(http.post('*/api/specs/spec-1/send', () => HttpResponse.json(dirty(23), { status: 409 })))
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Start coding' }))
    expect(await screen.findByText('and 3 more')).toBeInTheDocument()
    expect(screen.getByText('src/file-20.ts')).toBeInTheDocument()
    expect(screen.queryByText('src/file-21.ts')).not.toBeInTheDocument()
  })

  it('toasts the message for other send errors', async () => {
    server.use(
      http.post('*/api/specs/spec-1/send', () =>
        HttpResponse.json(
          { error: 'Conflict', message: 'Checkout is on another branch', code: 'WRONG_BRANCH' },
          { status: 409 },
        ),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(
      <ValidationSummary spec={createMockSpec({ ...base, validation: createMockValidation() })} />,
    )
    await user.click(screen.getByRole('button', { name: 'Start coding' }))
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Checkout is on another branch'))
    expect(screen.queryByText(/uncommitted changes/)).not.toBeInTheDocument()
  })
})
