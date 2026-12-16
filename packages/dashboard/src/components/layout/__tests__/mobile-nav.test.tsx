import { beforeEach, describe, expect, it, vi } from 'vitest'
import { act, renderWithRouterProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useSpecUIStore } from '@/features/specs/stores/spec-ui-store'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { useLayoutStore } from '@/stores/layout-store'
import { animateExits } from '@/test/animate-exits'
import { Header } from '../header'

/** jsdom has no `matchMedia`. Returns a function that widens the window past `lg`. */
function mockNarrowWindow() {
  const desktop = Object.assign(new EventTarget(), { matches: false })
  window.matchMedia = vi.fn().mockReturnValue(desktop)
  return () =>
    act(() => {
      desktop.matches = true
      desktop.dispatchEvent(new Event('change'))
    })
}

const menuButton = () => screen.findByRole('button', { name: 'Open menu' })

async function openDrawer(at = '/board') {
  const user = userEvent.setup()
  const { router } = renderWithRouterProviders(<Header />, { routePath: '$', initialEntry: at })
  await user.click(await menuButton())
  return { user, router, drawer: await screen.findByRole('dialog', { name: 'Navigation' }) }
}

const expectClosed = () => waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

describe('Mobile navigation', () => {
  let widen: () => void
  beforeEach(() => {
    widen = mockNarrowWindow()
    useSpecUIStore.setState({ isCreateModalOpen: false })
  })

  it('has a menu button where the sidebar does not show', async () => {
    renderWithRouterProviders(<Header />)
    const button = await menuButton()
    expect(button).toHaveClass('lg:hidden')
    expect(button).toHaveAttribute('aria-expanded', 'false')
  })

  it('opens with the same pages as the sidebar, and marks the open one', async () => {
    const { drawer } = await openDrawer('/specs/s1')

    const links = within(drawer).getAllByRole('link')
    expect(links.map((link) => [link.textContent, link.getAttribute('href')])).toEqual([
      ['Board', '/board'],
      ['Specs', '/specs'],
      ['Settings', '/settings'],
    ])
    expect(within(drawer).getByRole('link', { current: 'page' })).toHaveTextContent('Specs')
  })

  it('creates a task outside Specs', async () => {
    const { user, drawer } = await openDrawer('/board')
    await user.click(within(drawer).getByRole('button', { name: 'New Task' }))

    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(true)
    await expectClosed()
  })

  it('creates a spec inside Specs', async () => {
    const { user, drawer } = await openDrawer('/specs')
    await user.click(within(drawer).getByRole('button', { name: 'New Spec' }))

    expect(useSpecUIStore.getState().isCreateModalOpen).toBe(true)
    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(false)
    await expectClosed()
  })

  it.each([
    ['another page', 'Specs', '/specs'],
    ['the page that is already open', 'Board', '/board'],
  ])('closes when the user goes to %s', async (_, name, path) => {
    const { user, router, drawer } = await openDrawer('/board')
    await user.click(within(drawer).getByRole('link', { name }))

    await expectClosed()
    expect(router.state.location.pathname).toBe(path)
  })

  it('closes when the page changes in another way', async () => {
    const { router } = await openDrawer('/board')
    await act(() => router.navigate({ to: '/settings' }))
    await expectClosed()
  })

  it('gives the focus back to the menu button', async () => {
    const { user } = await openDrawer()
    await user.keyboard('{Escape}')
    await expectClosed()
    expect(await menuButton()).toHaveFocus()
  })

  it('closes when the window grows to where the sidebar shows', async () => {
    await openDrawer()
    widen()
    await expectClosed()
    expect(useLayoutStore.getState().isMobileNavOpen).toBe(false)
  })

  it('lets the first click after Escape reach the page, while the menu would still be sliding out', async () => {
    animateExits()
    const { user } = await openDrawer('/board')

    await user.keyboard('{Escape}')
    expect(useLayoutStore.getState().isMobileNavOpen).toBe(false)

    // user-event refuses a click on what `pointer-events: none` covers, as the browser does
    await user.click(screen.getByRole('button', { name: 'New Task' }))
    expect(useTaskUIStore.getState().isCreateModalOpen).toBe(true)
    expect(document.body.style.pointerEvents).toBe('')
  })
})
