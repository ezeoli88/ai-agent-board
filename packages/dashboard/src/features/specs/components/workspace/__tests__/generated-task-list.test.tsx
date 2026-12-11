import { describe, expect, it } from 'vitest'
import { createMockGeneratedTask } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent } from '@/test/test-utils'
import { GeneratedTaskList } from '../generated-task-list'

describe('GeneratedTaskList', () => {
  it('shows the empty text', () => {
    renderWithProviders(<GeneratedTaskList tasks={[]} />)
    expect(screen.getByText('No tasks yet.')).toBeInTheDocument()
  })

  it('shows id, story badge and file count, and expands to the touches', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <GeneratedTaskList
        tasks={[
          createMockGeneratedTask({ id: 'T001', touches: ['src/a.ts', 'src/b.ts'] }),
          createMockGeneratedTask({ id: 'T002', title: 'Second', user_story: null, touches: ['x.ts'] }),
        ]}
      />,
    )
    expect(screen.getByText('T001')).toBeInTheDocument()
    expect(screen.getByText('US-1')).toBeInTheDocument()
    expect(screen.getByText('No story')).toBeInTheDocument()
    expect(screen.getByText('2 files')).toBeInTheDocument()
    expect(screen.getByText('1 files')).toBeInTheDocument()
    expect(screen.queryByText('src/a.ts')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /T001/ }))
    expect(screen.getByText('src/a.ts')).toBeInTheDocument()
    expect(screen.getByText('src/b.ts')).toBeInTheDocument()
  })
})
