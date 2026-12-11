import { beforeEach, describe, it, expect } from 'vitest'
import { renderWithRouterProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import type { Spec } from '../../types'
import { useSpecUIStore } from '../../stores/spec-ui-store'
import { SpecDetail } from '../spec-detail'

const readySpec: Spec = {
  id: 'spec-1',
  repository_id: 'repo-1',
  title: 'quiero migrar esto a java',
  user_input: 'quiero migrar esto a java',
  draft_spec: '# Title',
  final_spec: null,
  agent_type: 'claude-code',
  agent_model: null,
  agent_effort: null,
  status: 'ready',
  task_id: null,
  created_at: '2026-12-11T09:00:00Z',
  updated_at: '2026-12-11T09:00:00Z',
}

function renderSpecPage() {
  return renderWithRouterProviders(<SpecDetail />, {
    routePath: '/specs/$specId',
    initialEntry: '/specs/spec-1',
  })
}

describe('SpecDetail', () => {
  beforeEach(() => {
    useSpecUIStore.getState().closeDrawer()
    server.use(http.get('*/api/repos', () => HttpResponse.json([])))
  })

  it('leaves Continue Refining and Send to Code to the drawer', async () => {
    server.use(http.get('*/api/specs/:id', () => HttpResponse.json(readySpec)))
    renderSpecPage()

    expect(await screen.findByRole('heading', { name: 'Title' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /continue refining/i })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /send to code/i })).not.toBeInTheDocument()
  })

  it.each([
    ['button', /back to specs/i],
    ['crumb', 'Specs'],
  ])('going back by the %s reopens the drawer of the spec', async (_, name) => {
    server.use(http.get('*/api/specs/:id', () => HttpResponse.json(readySpec)))
    const user = userEvent.setup()
    const { router } = renderSpecPage()

    await screen.findByRole('heading', { name: 'Title' })
    await user.click(screen.getByRole('link', { name }))

    await waitFor(() => expect(router.state.location.pathname).toBe('/specs'))
    expect(useSpecUIStore.getState().drawerSpecId).toBe('spec-1')
  })

  it('going back from a spec that does not exist opens no drawer', async () => {
    server.use(
      http.get('*/api/specs/:id', () =>
        HttpResponse.json({ error: 'Spec not found' }, { status: 404 })
      )
    )
    const user = userEvent.setup()
    const { router } = renderSpecPage()

    await screen.findByText('Spec Not Found')
    await user.click(screen.getAllByRole('link', { name: /back to specs/i })[0])

    await waitFor(() => expect(router.state.location.pathname).toBe('/specs'))
    expect(useSpecUIStore.getState().drawerSpecId).toBeNull()
  })
})
