import { describe, expect, it } from 'vitest'
import { renderWithRouterProviders, screen, userEvent, within } from '@/test/test-utils'
import { useLayoutStore } from '@/stores/layout-store'
import { Sidebar } from '../sidebar'

describe('Sidebar', () => {
  it('shows from lg only; below it the header has a menu', async () => {
    renderWithRouterProviders(<Sidebar />)
    expect(await screen.findByRole('complementary')).toHaveClass('hidden', 'lg:flex')
  })

  it('links to the same pages expanded and collapsed', async () => {
    const user = userEvent.setup()
    renderWithRouterProviders(<Sidebar />)
    const sidebar = await screen.findByRole('complementary')
    const names = () => within(sidebar).getAllByRole('link').map((link) => link.textContent)
    expect(names()).toEqual(['Board', 'Specs', 'Settings'])

    await user.click(screen.getByRole('button', { name: 'Collapse sidebar' }))
    expect(names()).toEqual(['Board', 'Specs', 'Settings'])
  })

  // The header is 56px tall and sits on top of the sidebar: a button any higher
  // is covered and cannot be clicked.
  it.each([
    ['expanded', false, 'Collapse sidebar'],
    ['collapsed', true, 'Expand sidebar'],
  ])('has its button below the header when %s', async (_, isSidebarCollapsed, name) => {
    useLayoutStore.setState({ isSidebarCollapsed })
    const user = userEvent.setup()
    renderWithRouterProviders(<Sidebar />)

    const button = await screen.findByRole('button', { name })
    expect(button).toHaveClass('top-17')
    await user.click(button)
    expect(useLayoutStore.getState().isSidebarCollapsed).toBe(!isSidebarCollapsed)
  })
})
