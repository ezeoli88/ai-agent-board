import { beforeAll, describe, it, expect, vi } from 'vitest'
import { renderWithRouterProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import type { Spec } from '../../types'
import { useSpecUIStore } from '../../stores/spec-ui-store'
import { SpecDrawer } from '../spec-drawer'

function buildSpec(overrides: Partial<Spec> = {}): Spec {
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
    ...overrides,
  }
}

function renderOpenDrawer(spec: Spec = buildSpec()) {
  server.use(http.get('*/api/specs/:id', () => HttpResponse.json(spec)))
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

describe('SpecDrawer — actions', () => {
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })

  it('a Ready spec offers Continue Refining and Send to Code', async () => {
    renderOpenDrawer()

    expect(await screen.findByRole('button', { name: /continue refining/i })).toBeEnabled()
    expect(screen.getByRole('button', { name: /send to code/i })).toBeEnabled()
  })

  it('Send to Code approves the spec', async () => {
    const approved = vi.fn()
    server.use(
      http.post('*/api/specs/:id/approve', ({ params }) => {
        approved(params.id)
        return HttpResponse.json({ task: { id: 'task-1' } })
      })
    )
    const user = userEvent.setup()
    renderOpenDrawer()

    await user.click(await screen.findByRole('button', { name: /send to code/i }))

    await waitFor(() => expect(approved).toHaveBeenCalledWith('spec-1'))
  })

  it('Continue Refining starts a run and shows the chat', async () => {
    const refined = vi.fn()
    server.use(
      http.post('*/api/specs/:id/refine', ({ params }) => {
        refined(params.id)
        return HttpResponse.json({ status: 'generating' })
      })
    )
    const user = userEvent.setup()
    renderOpenDrawer()

    await user.click(await screen.findByRole('tab', { name: 'Spec' }))
    await user.click(screen.getByRole('button', { name: /continue refining/i }))

    await waitFor(() => expect(refined).toHaveBeenCalledWith('spec-1'))
    await waitFor(() =>
      expect(screen.getByRole('tab', { name: 'Chat' })).toHaveAttribute('aria-selected', 'true')
    )
  })

  it('Send to Code waits until the spec has content', async () => {
    renderOpenDrawer(buildSpec({ status: 'draft', draft_spec: null }))

    expect(await screen.findByRole('button', { name: /send to code/i })).toBeDisabled()
    expect(screen.getByRole('button', { name: /continue refining/i })).toBeEnabled()
  })

  it('both actions wait while the agent is generating', async () => {
    renderOpenDrawer(buildSpec({ status: 'generating' }))

    expect(await screen.findByRole('button', { name: /send to code/i })).toBeDisabled()
    expect(screen.getByRole('button', { name: /continue refining/i })).toBeDisabled()
  })

  it('a spec already sent to code offers no actions', async () => {
    renderOpenDrawer(buildSpec({ task_id: 'task-1' }))

    await screen.findByRole('tab', { name: 'Chat' })
    expect(screen.queryByRole('button', { name: /send to code/i })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /continue refining/i })).not.toBeInTheDocument()
  })
})
