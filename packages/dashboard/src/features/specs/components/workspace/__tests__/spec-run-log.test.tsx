import { describe, expect, it } from 'vitest'
import { renderWithProviders, screen } from '@/test/test-utils'
import { SpecRunLog } from '../spec-run-log'

describe('SpecRunLog', () => {
  it('shows the empty text when there are no entries', () => {
    renderWithProviders(<SpecRunLog logs={[]} />)
    expect(screen.getByText("Waiting for the agent's first output…")).toBeInTheDocument()
  })

  it('renders the entries in order', () => {
    renderWithProviders(
      <SpecRunLog
        logs={[
          { id: '1', timestamp: '2026-12-11T09:00:00Z', level: 'info', message: 'Starting' },
          { id: '2', timestamp: '2026-12-11T09:00:01Z', level: 'error', message: 'Boom' },
        ]}
      />,
    )
    const items = screen.getAllByRole('listitem')
    expect(items.map((li) => li.textContent)).toEqual([
      expect.stringContaining('Starting'),
      expect.stringContaining('Boom'),
    ])
  })
})
