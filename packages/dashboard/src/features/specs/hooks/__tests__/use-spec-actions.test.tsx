import { describe, it, expect, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderHook, waitFor, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import {
  useCancelChain,
  useGenerateSpec,
  useOverrideValidation,
  useResumeChain,
  useSendToTasks,
  useValidateSpec,
} from '../use-spec-actions'
import { specKeys } from '../query-keys'
import { taskKeys } from '@/features/tasks/hooks/query-keys'
import { useSpec } from '../use-spec'

function wrapper() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
}

describe('generate / validate spec hooks', () => {
  it('useGenerateSpec POSTs to /generate', async () => {
    let calls = 0
    server.use(
      http.post('*/api/specs/s1/generate', () => {
        calls++
        return HttpResponse.json({ status: 'generating' })
      }),
    )
    const { result } = renderHook(() => useGenerateSpec(), { wrapper: wrapper() })
    await act(() => result.current.mutateAsync('s1'))
    expect(calls).toBe(1)
  })

  it('useValidateSpec POSTs to /validate', async () => {
    let calls = 0
    server.use(
      http.post('*/api/specs/s1/validate', () => {
        calls++
        return HttpResponse.json({ status: 'generating' })
      }),
    )
    const { result } = renderHook(() => useValidateSpec(), { wrapper: wrapper() })
    await act(() => result.current.mutateAsync('s1'))
    expect(calls).toBe(1)
  })

  it('useOverrideValidation POSTs to /override-validation, returns the spec and refetches the detail', async () => {
    let gets = 0
    const spec = createMockSpec({ id: 's1', stage: 'validate', status: 'ready' })
    server.use(
      http.get('*/api/specs/s1', () => {
        gets++
        return HttpResponse.json(spec)
      }),
      http.post('*/api/specs/s1/override-validation', () =>
        HttpResponse.json({ ...spec, validation_override: { iteration: 1, at: 't' } }),
      ),
    )
    const { result } = renderHook(() => ({ detail: useSpec('s1'), override: useOverrideValidation() }), {
      wrapper: wrapper(),
    })
    await waitFor(() => expect(result.current.detail.data?.id).toBe('s1'))
    expect(gets).toBe(1)

    let returned: unknown
    await act(async () => {
      returned = await result.current.override.mutateAsync('s1')
    })
    expect(returned).toMatchObject({ validation_override: { iteration: 1 } })
    await waitFor(() => expect(gets).toBe(2))
  })
})

describe('chain hooks', () => {
  async function run<T>(hook: () => T, url: string, call: (r: T) => Promise<unknown>) {
    let body: unknown = 'unset'
    server.use(
      http.post(url, async ({ request }) => {
        const text = await request.text()
        body = text ? JSON.parse(text) : null
        return HttpResponse.json(createMockSpec())
      }),
    )
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const spy = vi.spyOn(client, 'invalidateQueries')
    const { result } = renderHook(hook, {
      wrapper: ({ children }: { children: ReactNode }) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    })
    await act(() => call(result.current))
    const keys = spy.mock.calls.map((c) => JSON.stringify((c[0] as { queryKey: unknown }).queryKey))
    return { body, keys }
  }

  const expectInvalidated = (keys: string[]) => {
    expect(keys).toContain(JSON.stringify(specKeys.detail('s1')))
    expect(keys).toContain(JSON.stringify(specKeys.lists()))
    expect(keys).toContain(JSON.stringify(taskKeys.lists()))
  }

  it('useSendToTasks POSTs /send and invalidates spec and task lists', async () => {
    const { keys } = await run(() => useSendToTasks(), '*/api/specs/s1/send', (r) => r.mutateAsync('s1'))
    expectInvalidated(keys)
  })

  it('useResumeChain POSTs /resume with note and keep_changes', async () => {
    const { body, keys } = await run(() => useResumeChain(), '*/api/specs/s1/resume', (r) =>
      r.mutateAsync({ id: 's1', note: 'try again', keep_changes: true }),
    )
    expect(body).toEqual({ note: 'try again', keep_changes: true })
    expectInvalidated(keys)
  })

  it('useCancelChain POSTs /cancel-chain', async () => {
    const { keys } = await run(() => useCancelChain(), '*/api/specs/s1/cancel-chain', (r) => r.mutateAsync('s1'))
    expectInvalidated(keys)
  })
})
