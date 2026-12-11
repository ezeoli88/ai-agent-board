import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderHook, waitFor, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { server } from '@/test/msw-server'
import { useSpecAttachments, useUploadSpecAttachments } from '../use-spec-attachments'

const attachment = {
  id: 'a1',
  spec_id: 's1',
  filename: 'a.md',
  mime_type: 'text/markdown',
  size_bytes: 1,
  created_at: '2026-12-11T09:00:00Z',
}

function wrapper() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
}

describe('spec attachment hooks', () => {
  it('lists attachments and refetches after an upload', async () => {
    let gets = 0
    server.use(
      http.get('*/api/specs/s1/attachments', () => {
        gets++
        return HttpResponse.json([attachment])
      }),
      http.post('*/api/specs/s1/attachments', () => HttpResponse.json([attachment], { status: 201 })),
    )
    const { result } = renderHook(
      () => ({ list: useSpecAttachments('s1'), upload: useUploadSpecAttachments() }),
      { wrapper: wrapper() },
    )
    await waitFor(() => expect(result.current.list.data).toEqual([attachment]))
    expect(gets).toBe(1)

    await act(() =>
      result.current.upload.mutateAsync({ id: 's1', files: [new File(['a'], 'a.md')] }),
    )
    await waitFor(() => expect(gets).toBe(2))
  })

  it('does not fetch when specId is null', () => {
    const { result } = renderHook(() => useSpecAttachments(null), { wrapper: wrapper() })
    expect(result.current.fetchStatus).toBe('idle')
  })
})
