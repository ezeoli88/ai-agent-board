import { describe, expect, it } from 'vitest'
import { renderWithRouterProviders, screen, userEvent } from '@/test/test-utils'
import { useSpecUIStore } from '@/features/specs/stores/spec-ui-store'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { Header } from '../header'

describe('Header height', () => {
  // The pages below are `100vh - 56px` tall. A border outside the 56px makes the
  // document 1px taller than the window, and every page gets a scrollbar.
  it('includes the border', async () => {
    renderWithRouterProviders(<Header />)
    expect(await screen.findByRole('banner')).toHaveClass('h-14', 'border-b')
  })
})

describe('Header create button', () => {
  it.each([
    ['/specs', '/specs'],
    ['/specs/$specId', '/specs/s1'],
  ])('on %s opens the New Spec dialog in place', async (routePath, initialEntry) => {
    useSpecUIStore.setState({ isCreateModalOpen: false })
    const user = userEvent.setup()
    const { router } = renderWithRouterProviders(<Header />, { routePath, initialEntry })

    await user.click(await screen.findByRole('button', { name: 'New Spec' }))

    expect(useSpecUIStore.getState().isCreateModalOpen).toBe(true)
    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(false)
    // The dialog lives in the specs workspace, so there is no redirect.
    expect(router.state.location.pathname).toBe(initialEntry)
  })

  it('outside Specs opens the New Task dialog', async () => {
    const user = userEvent.setup()
    renderWithRouterProviders(<Header />, { routePath: '/board', initialEntry: '/board' })

    await user.click(await screen.findByRole('button', { name: 'New Task' }))

    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(true)
  })
})
