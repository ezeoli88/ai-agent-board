import { describe, expect, it } from 'vitest'
import { fireEvent, renderWithProviders, screen } from '@/test/test-utils'
import type { SpecLogEntry } from '../../../hooks/use-spec-sse'
import { SpecRunLog } from '../spec-run-log'

function entries(count: number): SpecLogEntry[] {
  return Array.from({ length: count }, (_, i) => ({
    id: String(i + 1),
    timestamp: '2026-12-11T09:00:00Z',
    level: 'info',
    message: `Line ${i + 1}`,
  }))
}

/** jsdom has no layout: give the list a fixed geometry. */
function layOut(list: HTMLElement, scrollHeight: number, clientHeight = 100) {
  Object.defineProperty(list, 'scrollHeight', { configurable: true, get: () => scrollHeight })
  Object.defineProperty(list, 'clientHeight', { configurable: true, get: () => clientHeight })
}

/** Scrolls the list as a user would. */
function scrollTo(list: HTMLElement, top: number) {
  list.scrollTop = top
  fireEvent.scroll(list)
}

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

  it('scrolls to the newest entry when entries are appended', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={entries(2)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    layOut(list, 500)

    rerender(<SpecRunLog logs={entries(3)} />)

    expect(list.scrollTop).toBe(500)
  })

  it('stops following while the user has scrolled up, and follows again back at the bottom', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={entries(2)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    layOut(list, 500)

    scrollTo(list, 50)
    rerender(<SpecRunLog logs={entries(3)} />)
    expect(list.scrollTop).toBe(50)

    // Back at the bottom (500 - 400 - 100 = 0 px left).
    scrollTo(list, 400)
    layOut(list, 600)
    rerender(<SpecRunLog logs={entries(4)} />)
    expect(list.scrollTop).toBe(600)
  })
})
