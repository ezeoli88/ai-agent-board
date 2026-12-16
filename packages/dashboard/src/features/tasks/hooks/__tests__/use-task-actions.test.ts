import { createElement, type ReactNode } from 'react'
import { describe, it, expect, vi } from 'vitest'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook } from '@testing-library/react'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { ApiClientError } from '@/lib/api-client'
import { getApproveTaskErrorMessage, useTaskActions } from '../use-task-actions'

vi.mock('@tanstack/react-router', () => ({ useRouter: () => ({ navigate: vi.fn() }) }))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }))

describe('cancel', () => {
  async function cancelWith(answer: { status: string; message?: string }) {
    vi.clearAllMocks()
    server.use(http.post('*/api/tasks/t1/cancel', () => HttpResponse.json(answer)))
    const wrapper = ({ children }: { children: ReactNode }) =>
      createElement(QueryClientProvider, { client: new QueryClient() }, children)
    const { result } = renderHook(() => useTaskActions('t1'), { wrapper })
    await act(() => result.current.cancel.mutateAsync())
  }

  it('says a standard task is canceled', async () => {
    await cancelWith({ status: 'canceled' })
    // As its status says: "Canceled"
    expect(toast.success).toHaveBeenCalledExactlyOnceWith('Task canceled')
    expect(toast.info).not.toHaveBeenCalled()
  })

  it('says the agent of a spec card is only stopping', async () => {
    await cancelWith({ status: 'cancel_requested', message: 'The agent is stopping.' })
    expect(toast.info).toHaveBeenCalledExactlyOnceWith('Stopping the agent', {
      description: 'The card updates when its run ends.',
    })
    expect(toast.success).not.toHaveBeenCalled()
  })
})

describe('getApproveTaskErrorMessage', () => {
  it('maps LOCAL_REPO_NO_ORIGIN to a clear UI message', () => {
    const error = new ApiClientError('backend message', 400, 'LOCAL_REPO_NO_ORIGIN')
    const message = getApproveTaskErrorMessage(error)
    expect(message).toContain('no tiene remote origin')
  })

  it('maps LOCAL_REPO_ORIGIN_IS_LOCAL to a clear UI message', () => {
    const error = new ApiClientError('backend message', 400, 'LOCAL_REPO_ORIGIN_IS_LOCAL')
    const message = getApproveTaskErrorMessage(error)
    expect(message).toContain('ruta local')
  })

  it('maps LOCAL_REPO_PATH_NOT_FOUND to a clear UI message', () => {
    const error = new ApiClientError('backend message', 400, 'LOCAL_REPO_PATH_NOT_FOUND')
    const message = getApproveTaskErrorMessage(error)
    expect(message).toContain('ruta del repo local no existe')
  })

  it('maps LOCAL_REPO_INVALID to a clear UI message', () => {
    const error = new ApiClientError('backend message', 400, 'LOCAL_REPO_INVALID')
    const message = getApproveTaskErrorMessage(error)
    expect(message).toContain('no es un repositorio Git valido')
  })

  it('maps REMOTE_PROVIDER_NOT_SUPPORTED to a clear UI message', () => {
    const error = new ApiClientError('backend message', 400, 'REMOTE_PROVIDER_NOT_SUPPORTED')
    const message = getApproveTaskErrorMessage(error)
    expect(message).toContain('GitHub o GitLab')
  })

  it('falls back to default message for unknown errors', () => {
    const error = new Error('Unexpected boom')
    const message = getApproveTaskErrorMessage(error)
    // As the button says: "Create PR"
    expect(message).toBe('Failed to create the PR: Unexpected boom')
  })
})
