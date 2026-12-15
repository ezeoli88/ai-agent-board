import { describe, it, expect, vi } from 'vitest'
import { screen, waitFor } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { EditTaskDialog } from '../edit-task-dialog'

vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }))

function setup(description = 'Add a date filter') {
  const task = createMockTask({ status: 'draft', description, user_input: description })
  const patches: Array<Record<string, unknown>> = []
  server.use(
    http.patch('*/api/tasks/:id', async ({ request }) => {
      patches.push((await request.json()) as Record<string, unknown>)
      return HttpResponse.json({ ...task })
    })
  )
  renderWithProviders(<EditTaskDialog task={task} open onOpenChange={() => {}} />)
  return { patches }
}

describe('EditTaskDialog', () => {
  it('accepts a short description, like Create does', async () => {
    const { patches } = setup()
    const user = userEvent.setup()
    const field = screen.getByLabelText('What do you need?')
    await user.clear(field)
    await user.type(field, 'abc')

    const save = screen.getByRole('button', { name: 'Save Changes' })
    expect(save).toBeEnabled()
    await user.click(save)

    await waitFor(() => expect(patches).toHaveLength(1))
    expect(patches[0]).toMatchObject({ description: 'abc', user_input: 'abc' })
  })

  it('says why Save is disabled when the description is empty', async () => {
    setup()
    const user = userEvent.setup()
    await user.clear(screen.getByLabelText('What do you need?'))

    expect(screen.getByRole('button', { name: 'Save Changes' })).toBeDisabled()
    expect(screen.getByText('Add a description to save.')).toBeInTheDocument()
  })

  it('no longer mentions the spec or the PM Agent', () => {
    setup()
    expect(screen.queryByText(/PM Agent/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/spec/i)).not.toBeInTheDocument()
  })
})
