'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { specsApi } from '@/lib/api-client'
import { specKeys } from './query-keys'

export function useRefineSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.refine(id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: specKeys.all }),
  })
}

export function useSpecFeedback() {
  return useMutation({
    mutationFn: ({ id, message }: { id: string; message: string }) =>
      specsApi.sendFeedback(id, message),
  })
}

export function useCancelSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.cancel(id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: specKeys.all }),
  })
}

function invalidateSpec(queryClient: ReturnType<typeof useQueryClient>, id: string) {
  return Promise.all([
    queryClient.invalidateQueries({ queryKey: specKeys.detail(id) }),
    queryClient.invalidateQueries({ queryKey: specKeys.lists() }),
  ])
}

/** Confirms the brief; `brief` is the (possibly edited) text, or null to keep the agent's. */
export function useConfirmBrief() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, brief }: { id: string; brief: string | null }) =>
      specsApi.confirmBrief(id, brief),
    onSuccess: (_data, { id }) => invalidateSpec(queryClient, id),
  })
}

export function useReopenBrief() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.reopenBrief(id),
    onSuccess: (_data, id) => invalidateSpec(queryClient, id),
  })
}

/** Starts task generation from the confirmed brief. */
export function useGenerateSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.generate(id),
    onSuccess: (_data, id) => invalidateSpec(queryClient, id),
  })
}

/** Re-runs the coverage validation. */
export function useValidateSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.validate(id),
    onSuccess: (_data, id) => invalidateSpec(queryClient, id),
  })
}

/** Accepts the current validation's gaps so the spec can be sent to Tasks. */
export function useOverrideValidation() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.overrideValidation(id),
    onSuccess: (_data, id) => invalidateSpec(queryClient, id),
  })
}
