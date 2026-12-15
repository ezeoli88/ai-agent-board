import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockRepo } from '@/test/repo-fixture'
import { renderWithProviders, waitFor } from '@/test/test-utils'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import HomePage from '../page'

const { navigate } = vi.hoisted(() => ({ navigate: vi.fn() }))
vi.mock('@tanstack/react-router', () => ({ useRouter: () => ({ navigate }) }))

const failed = () => HttpResponse.json({ message: 'Down' }, { status: 502 })

describe('HomePage', () => {
  beforeEach(() => navigate.mockClear())

  it.each([
    ['the board when there are repos', () => HttpResponse.json([createMockRepo()]), null, '/board'],
    ['/repos when there are none, whatever is stored', () => HttpResponse.json([]), 'repo-1', '/repos'],
    ['the board when the list fails and a repo is stored', failed, 'repo-1', '/board'],
    ['/repos when the list fails and none is stored', failed, null, '/repos'],
  ])('goes to %s', async (_, answer, stored, to) => {
    useRepoStore.getState().setSelectedRepoId(stored)
    server.use(http.get('*/api/repos', answer))
    renderWithProviders(<HomePage />)

    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to }))
    expect(navigate).toHaveBeenCalledTimes(1)
  })
})
