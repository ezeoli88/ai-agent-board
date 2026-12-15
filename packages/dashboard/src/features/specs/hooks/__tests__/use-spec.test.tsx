import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, renderHook } from '@testing-library/react'
import { QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { createTestQueryClient } from '@/test/test-utils'
import { createMockSpec } from '@/test/fixtures'
import { specsApi } from '@/lib/api-client'
import type { SpecStatus } from '../../types'
import { useSpec } from '../use-spec'

describe('useSpec', () => {
  let status: SpecStatus
  let requests: number

  beforeEach(() => {
    vi.useFakeTimers()
    requests = 0
    vi.spyOn(specsApi, 'getById').mockImplementation(async (id) => {
      requests++
      return createMockSpec({ id, status })
    })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
  /** One wait between requests, and a moment for the answer to arrive. */
  const ROUND = 3_050

  function render<T>(useHook: () => T) {
    const client = createTestQueryClient()
    return renderHook(useHook, {
      wrapper: ({ children }: { children: ReactNode }) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    })
  }

  it('asks again every 3 seconds while the agent runs, and sees it end without any event', async () => {
    status = 'generating'
    const { result } = render(() => useSpec('s1'))
    await pass(50)
    expect(requests).toBe(1)
    await pass(ROUND)
    expect(requests).toBe(2)

    status = 'cancelled'
    await pass(ROUND)
    expect(result.current.data?.status).toBe('cancelled')
    await pass(30_000)
    expect(requests).toBe(3)
  })

  it.each<SpecStatus>(['draft', 'ready', 'failed', 'cancelled'])('asks once for a spec that is %s', async (idle) => {
    status = idle
    render(() => useSpec('s1'))
    await pass(30_000)
    expect(requests).toBe(1)
  })

  it('asks once each time, however many components show the spec', async () => {
    status = 'generating'
    render(() => [useSpec('s1'), useSpec('s1'), useSpec('s1')])
    await pass(50)
    await pass(ROUND)
    await pass(ROUND)
    expect(requests).toBe(3)
  })
})
