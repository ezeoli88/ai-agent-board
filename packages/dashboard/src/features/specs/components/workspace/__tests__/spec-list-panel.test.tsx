import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { screen, within, waitFor, renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import { SpecListPanel } from '../spec-list-panel'

function mockSpecs(specs: ReturnType<typeof createMockSpec>[]) {
  server.use(http.get('*/api/specs', () => HttpResponse.json(specs)))
}

describe('SpecListPanel', () => {
  // Radix ScrollArea uses ResizeObserver, which jsdom lacks
  beforeAll(() => installRadixSelectPolyfills())

  beforeEach(() => {
    useRepoStore.setState({ selectedRepoId: 'repo-1' })
  })

  const specs = [
    createMockSpec({ id: 'a', title: 'Refine me', stage: 'refine', status: 'generating', updated_at: '2026-12-11T10:00:00Z' }),
    createMockSpec({ id: 'b', title: 'Validate me', stage: 'validate', status: 'ready', updated_at: '2026-12-11T11:00:00Z' }),
    createMockSpec({ id: 'c', title: 'Already sent', stage: 'sent', status: 'ready', updated_at: '2026-12-11T12:00:00Z' }),
  ]

  it('groups active specs and an Implementation group, most recent first', async () => {
    mockSpecs(specs)
    renderWithProviders(<SpecListPanel selectedSpecId={null} onSelect={() => {}} />)

    const sentGroup = await screen.findByRole('group', { name: 'Implementation' })
    expect(within(sentGroup).getByText('Already sent')).toBeInTheDocument()
    expect(within(sentGroup).queryByText('Refine me')).not.toBeInTheDocument()

    const activeGroup = screen.getByRole('group', { name: 'Active' })
    const rows = within(activeGroup).getAllByRole('button')
    expect(rows[0]).toHaveTextContent('Validate me')
    expect(rows[1]).toHaveTextContent('Refine me')
  })

  it('calls onSelect with the row id', async () => {
    mockSpecs(specs)
    const onSelect = vi.fn()
    renderWithProviders(<SpecListPanel selectedSpecId={null} onSelect={onSelect} />)
    await userEvent.click(await screen.findByRole('button', { name: /Refine me/ }))
    expect(onSelect).toHaveBeenCalledWith('a')
  })

  it('marks the selected row with aria-current', async () => {
    mockSpecs(specs)
    renderWithProviders(<SpecListPanel selectedSpecId="b" onSelect={() => {}} />)
    const row = await screen.findByRole('button', { name: /Validate me/ })
    expect(row).toHaveAttribute('aria-current', 'true')
    expect(screen.getByRole('button', { name: /Refine me/ })).not.toHaveAttribute('aria-current')
  })

  it('shows the empty state', async () => {
    mockSpecs([])
    renderWithProviders(<SpecListPanel selectedSpecId={null} onSelect={() => {}} />)
    await waitFor(() =>
      expect(screen.getByText('No specs yet. Create one with New Spec.')).toBeInTheDocument(),
    )
  })

  it('falls back to user_input when the title is empty', async () => {
    mockSpecs([createMockSpec({ id: 'z', title: '', user_input: 'From the input' })])
    renderWithProviders(<SpecListPanel selectedSpecId={null} onSelect={() => {}} />)
    expect(await screen.findByText('From the input')).toBeInTheDocument()
  })

  it('colors the failed segment and hint with defined amber classes', async () => {
    mockSpecs([createMockSpec({ id: 'f', title: 'Broken', stage: 'refine', status: 'failed', refine_messages: [{ role: 'user', content: 'x', at: 't' }] })])
    renderWithProviders(<SpecListPanel selectedSpecId={null} onSelect={() => {}} />)
    const row = await screen.findByRole('button', { name: /Broken/ })
    expect(within(row).getByText('Agent run failed')).toHaveClass('text-amber-600')
    expect(row.querySelector('.bg-amber-500')).not.toBeNull()
  })
})
