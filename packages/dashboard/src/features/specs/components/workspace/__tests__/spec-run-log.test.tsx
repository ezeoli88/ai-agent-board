import { describe, expect, it } from 'vitest'
import { renderWithProviders, screen } from '@/test/test-utils'
import { hide, layOut, scrollTo, setSize } from '../../../hooks/__tests__/fake-layout'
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

const STATE_BLOCK = '---REFINE_STATE_START---\n{"question":"Q?","brief":null}\n---REFINE_STATE_END---'

function entry(level: string, message: string, id = '1'): SpecLogEntry {
  return { id, timestamp: '2026-12-11T09:00:00Z', level, message }
}

describe('SpecRunLog', () => {
  it('shows the empty text when there are no entries', () => {
    renderWithProviders(<SpecRunLog logs={[]} />)
    expect(screen.getByText("Waiting for the agent's first output…")).toBeInTheDocument()
    // The screens around it already announce the run in a status line.
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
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

  it('hides the machine-readable block of an agent entry and keeps its prose', () => {
    renderWithProviders(<SpecRunLog logs={[entry('agent', `Reviewed the repository.\n\n${STATE_BLOCK}`)]} />)
    expect(screen.getByRole('listitem').textContent).toBe('Reviewed the repository.')
  })

  it('skips an agent entry that is only a block', () => {
    renderWithProviders(
      <SpecRunLog logs={[entry('info', 'Starting', '1'), entry('agent', STATE_BLOCK, '2')]} />,
    )
    expect(screen.getAllByRole('listitem').map((li) => li.textContent)).toEqual(['Starting'])
  })

  it('leaves an agent entry with a START marker and no END unchanged', () => {
    const message = 'I will end with a block.\n---REFINE_STATE_START---\nThat is the marker.'
    renderWithProviders(<SpecRunLog logs={[entry('agent', message)]} />)
    expect(screen.getByRole('listitem').textContent).toBe(message)
  })

  it('hides a block that arrives one line per entry', () => {
    const lines = ['Tool: Read README.md', 'CLI: Checked the repo.', ...STATE_BLOCK.split('\n').map((l) => `CLI: ${l}`)]
    renderWithProviders(<SpecRunLog logs={lines.map((line, i) => entry('info', line, String(i)))} />)
    expect(screen.getAllByRole('listitem').map((li) => li.textContent)).toEqual([
      'Tool: Read README.md',
      'CLI: Checked the repo.',
    ])
  })

  it('shows the empty text when no entry is left to show', () => {
    renderWithProviders(<SpecRunLog logs={[entry('agent', STATE_BLOCK)]} />)
    expect(screen.getByText("Waiting for the agent's first output…")).toBeInTheDocument()
    expect(screen.queryByRole('list')).not.toBeInTheDocument()
  })

  it('shows a message once when the server also logs a copy of it', () => {
    const long = `Second message ${'x'.repeat(1200)}`
    renderWithProviders(
      <SpecRunLog
        logs={[
          entry('info', 'Agent: First message', '1'),
          entry('agent', 'First message', '2'),
          entry('info', 'Tool: Read: README.md', '3'),
          entry('info', `Agent: ${long.slice(0, 1000)}`, '4'),
          entry('agent', long, '5'),
          entry('info', 'Agent: Only in the log', '6'),
        ]}
      />,
    )
    expect(screen.getAllByRole('listitem').map((li) => li.textContent)).toEqual([
      'First message',
      'Tool: Read: README.md',
      long,
      'Agent: Only in the log',
    ])
  })

  // The server repeats the agent's text in `info` logs, cut at a fixed length.
  it('hides a block that was cut off in an "Agent: " copy', () => {
    const message = 'Agent: Reviewed the repository.\n\n---REFINE_STATE_START---\n{"cat'
    renderWithProviders(<SpecRunLog logs={[entry('info', message)]} />)
    expect(screen.getByRole('listitem').textContent).toBe('Agent: Reviewed the repository.')
  })

  it('hides a complete block in a "Result: " copy', () => {
    const message = `Result: Reviewed the repository.\n\n${STATE_BLOCK}`
    renderWithProviders(<SpecRunLog logs={[entry('info', message)]} />)
    expect(screen.getByRole('listitem').textContent).toBe('Result: Reviewed the repository.')
  })

  it('skips a copy that is only a block', () => {
    renderWithProviders(
      <SpecRunLog
        logs={[
          entry('info', 'Starting', '1'),
          entry('info', `Agent: ${STATE_BLOCK}`, '2'),
          entry('info', 'Result: ---REFINE_STATE_START---\n{"cat', '3'),
        ]}
      />,
    )
    expect(screen.getAllByRole('listitem').map((li) => li.textContent)).toEqual(['Starting'])
  })

  it.each([
    ['info', `Tool: Bash: echo '${STATE_BLOCK}'`],
    ['info', 'Tool: Grep: ---REFINE_STATE_START---'],
    ['warn', `Agent: ${STATE_BLOCK}`],
    ['error', `Refine output was invalid:\n${STATE_BLOCK}`],
  ])('leaves other text that contains a block unchanged (%s)', (level, message) => {
    renderWithProviders(<SpecRunLog logs={[entry(level, message)]} />)
    expect(screen.getByRole('listitem').textContent).toBe(message)
  })

  it('scrolls to the newest entry when entries are appended', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={entries(2)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    layOut(list, 400, 100)

    // The list has a maximum height: a new entry does not resize it.
    setSize(list, 500, 100)
    rerender(<SpecRunLog logs={entries(3)} />)
    expect(list.scrollTop).toBe(500)
  })

  it('is at the newest entry when its tab comes to the front', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={[]} />)
    rerender(<SpecRunLog logs={entries(1)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    // Hidden: nothing scrolls while the entries arrive.
    hide(list)
    rerender(<SpecRunLog logs={entries(3)} />)

    layOut(list, 500, 100)
    expect(list.scrollTop).toBe(500)
  })

  it('is where the user scrolled up to when its tab comes back to the front', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={entries(2)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    layOut(list, 500, 100)
    scrollTo(list, 50)

    hide(list)
    rerender(<SpecRunLog logs={entries(3)} />)
    layOut(list, 600, 100)
    expect(list.scrollTop).toBe(50)
  })

  it('stops following while the user has scrolled up, and follows again back at the bottom', () => {
    const { rerender } = renderWithProviders(<SpecRunLog logs={entries(2)} />)
    const list = screen.getByRole('list', { name: 'Agent output' })
    layOut(list, 500, 100)

    scrollTo(list, 50)
    rerender(<SpecRunLog logs={entries(3)} />)
    expect(list.scrollTop).toBe(50)

    // Back at the bottom (500 - 400 - 100 = 0 px left).
    scrollTo(list, 400)
    setSize(list, 600, 100)
    rerender(<SpecRunLog logs={entries(4)} />)
    expect(list.scrollTop).toBe(600)
  })
})
