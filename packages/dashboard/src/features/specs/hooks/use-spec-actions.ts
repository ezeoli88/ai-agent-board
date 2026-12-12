'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { specsApi } from '@/lib/api-client'
import { taskKeys } from '@/features/tasks/hooks/query-keys'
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

/** Chain actions also change the chain's tasks, so the task lists refresh too. */
function invalidateChain(queryClient: ReturnType<typeof useQueryClient>, id: string) {
  return Promise.all([
    invalidateSpec(queryClient, id),
    queryClient.invalidateQueries({ queryKey: taskKeys.lists() }),
  ])
}

/** Sends the validated spec to Tasks; a 409 carries `code` and `details.files`. */
export function useSendToTasks() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.send(id),
    onSuccess: (_data, id) => invalidateChain(queryClient, id),
  })
}

/** Resumes a failed chain. A 200 can carry `status: 'failed'`: the UI shows the stored state. */
export function useResumeChain() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, note, keep_changes }: { id: string; note?: string; keep_changes?: boolean }) =>
      specsApi.resume(id, { note, keep_changes }),
    onSuccess: (_data, { id }) => invalidateChain(queryClient, id),
  })
}

export function useCancelChain() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.cancelChain(id),
    onSuccess: (_data, id) => invalidateChain(queryClient, id),
  })
}
