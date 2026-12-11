import { beforeAll, describe, it, expect, vi } from 'vitest'
import { renderWithRouterProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import type { Spec } from '../../types'
import { useSpecUIStore } from '../../stores/spec-ui-store'
import { SpecDrawer } from '../spec-drawer'

function buildReadySpec(): Spec {
  return {
    id: 'spec-1',
    repository_id: 'repo-1',
    title: 'quiero migrar esto a java',
    user_input: 'quiero migrar esto a java',
    draft_spec: '# Title\n\n| a | b |\n|---|---|\n| 1 | 2 |',
    final_spec: null,
    agent_type: 'claude-code',
    agent_model: null,
    agent_effort: null,
    status: 'ready',
    task_id: null,
    created_at: '2026-12-11T09:00:00Z',
    updated_at: '2026-12-11T09:00:00Z',
  }
}

function renderOpenDrawer() {
  server.use(http.get('*/api/specs/:id', () => HttpResponse.json(buildReadySpec())))
  useSpecUIStore.getState().openDrawer('spec-1')
  return renderWithRouterProviders(<SpecDrawer />)
}

describe('SpecDrawer — viewing the spec', () => {
  beforeAll(() => {
    // jsdom has no layout, so it does not implement scrollIntoView.
    Element.prototype.scrollIntoView = vi.fn()
  })

  it('View Spec opens the spec page and closes the drawer', async () => {
    const user = userEvent.setup()
    const { router } = renderOpenDrawer()

    await user.click(await screen.findByRole('button', { name: /view spec/i }))

    await waitFor(() => expect(router.state.location.pathname).toBe('/specs/spec-1'))
    expect(useSpecUIStore.getState().drawerSpecId).toBeNull()
  })

  it('the Spec tab renders the markdown', async () => {
    const user = userEvent.setup()
    renderOpenDrawer()

    await user.click(await screen.findByRole('tab', { name: 'Spec' }))

    expect(await screen.findByRole('heading', { name: 'Title' })).toBeInTheDocument()
    expect(screen.getByRole('table')).toBeInTheDocument()
  })

  it('the Spec tab links to the full page', async () => {
    const user = userEvent.setup()
    renderOpenDrawer()

    await user.click(await screen.findByRole('tab', { name: 'Spec' }))

    expect(await screen.findByRole('link', { name: /open full page/i })).toHaveAttribute(
      'href',
      '/specs/spec-1'
    )
  })
})
