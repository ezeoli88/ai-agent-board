import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderHook, waitFor, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { useGenerateSpec, useOverrideValidation, useValidateSpec } from '../use-spec-actions'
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
