'use client'

import { useQuery } from '@tanstack/react-query'
import { specKeys } from './query-keys'
import { specsApi } from '@/lib/api-client'

/**
 * One spec. While its agent runs it is fetched again every 3 seconds, as `useSpecs` does: the
 * events that say the run ended can be lost (sleep, network), and the panel would wait forever.
 */
export function useSpec(id: string | null) {
  return useQuery({
    queryKey: specKeys.detail(id!),
    queryFn: () => specsApi.getById(id!),
    enabled: !!id,
    refetchInterval: (query) => (query.state.data?.status === 'generating' ? 3000 : false),
  })
}
