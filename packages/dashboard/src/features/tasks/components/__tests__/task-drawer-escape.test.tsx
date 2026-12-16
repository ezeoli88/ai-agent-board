import { describe, it, expect, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { animateExits } from '@/test/animate-exits'
import { act, renderWithRouterProviders, screen, userEvent } from '@/test/test-utils'
import { Header } from '@/components/layout/header'
import { useTaskUIStore } from '../../stores/task-ui-store'
import { TaskDrawer } from '../task-drawer'

beforeEach(() => {
  server.use(
    http.get('*/api/tasks/t1', () => HttpResponse.json(createMockTask({ id: 't1', status: 'draft' }))),
    http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
    http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
  )
})

describe('Closing the drawer with Escape', () => {
  it('lets the first click on New Task open the dialog, while the drawer would still be sliding out', async () => {
    animateExits()
    const user = userEvent.setup()
    renderWithRouterProviders(
      <>
        <Header />
        <TaskDrawer />
      </>,
      { routePath: '/board', initialEntry: '/board' },
    )
    const newTask = await screen.findByRole('button', { name: 'New Task' })
    act(() => useTaskUIStore.getState().openDrawer('t1'))
    expect(await screen.findByRole('dialog')).toBeInTheDocument()

    await user.keyboard('{Escape}')
    expect(useTaskUIStore.getState().drawerTaskId).toBeNull()

    // user-event refuses a click on what `pointer-events: none` covers, as the browser does
    await user.click(newTask)
    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(true)
    expect(document.body.style.pointerEvents).toBe('')
  })
})
