import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, renderHook } from '@testing-library/react'
import { QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { createTestQueryClient } from '@/test/test-utils'
import { createMockTask } from '@/test/fixtures'
import { tasksApi } from '@/lib/api-client'
import { useDataInvalidation } from '@/hooks/use-data-invalidation'
import type { TaskStatus } from '../../types'
import { useTasks } from '../use-tasks'

interface MockStream {
  url: string
  simulateOpen: () => void
  simulateError: () => void
}

/** The /api/events stream opened last. */
function eventsChannel(): MockStream {
  const { instances } = EventSource as unknown as { instances: MockStream[] }
  return instances.filter((stream) => stream.url.includes('/api/events')).at(-1)!
}

describe('useTasks while a task runs', () => {
  let status: TaskStatus
  let requests: number

  beforeEach(() => {
    vi.useFakeTimers()
    requests = 0
    status = 'coding'
    vi.spyOn(tasksApi, 'getAll').mockImplementation(async () => {
      requests++
      return [createMockTask({ status })]
    })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))

  /** The board: the app's /api/events channel and a task list. */
  function renderBoard() {
    const client = createTestQueryClient()
    return renderHook(
      () => {
        useDataInvalidation()
        return useTasks()
      },
      {
        wrapper: ({ children }: { children: ReactNode }) => (
          <QueryClientProvider client={client}>{children}</QueryClientProvider>
        ),
      },
    )
  }

  it('asks once a minute while /api/events is connected: it tells of each change', async () => {
    renderBoard()
    act(() => eventsChannel().simulateOpen())
    await pass(50)
    expect(requests).toBe(1)
    await pass(15 * 60_000)
    expect(requests).toBe(16)
  })

  it('asks every 3 seconds while /api/events is down, and once more when it is back', async () => {
    renderBoard()
    act(() => eventsChannel().simulateOpen())
    await pass(50)
    act(() => eventsChannel().simulateError())
    await pass(9_000)
    expect(requests).toBe(4)

    act(() => eventsChannel().simulateOpen())
    await pass(50)
    expect(requests).toBe(5)
    await pass(30_000)
    expect(requests).toBe(5)
  })

  it('stops asking once no task runs', async () => {
    renderBoard()
    await pass(50)
    status = 'awaiting_review'
    await pass(3_050)
    expect(requests).toBe(2)
    await pass(5 * 60_000)
    expect(requests).toBe(2)
  })
})
