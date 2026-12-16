import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderHook, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { server } from '@/test/msw-server'
import { createMockChainTask } from '@/test/fixtures'
import { useTasks } from '../use-tasks'

describe('useTasks spec_id filter', () => {
  it('sends spec_id as a query param', async () => {
    let seen: string | null = 'unset'
    server.use(
      http.get('*/api/tasks', ({ request }) => {
        seen = new URL(request.url).searchParams.get('spec_id')
        return HttpResponse.json([createMockChainTask()])
      }),
    )
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const { result } = renderHook(() => useTasks({ spec_id: 'spec-9' }), {
      wrapper: ({ children }: { children: ReactNode }) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    })
    await waitFor(() => expect(result.current.isSuccess).toBe(true))
    expect(seen).toBe('spec-9')
  })
})
