'use client'

import { useIsMutating, useMutation, useQueryClient } from '@tanstack/react-query'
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

/** Key of the requests that take a spec out of the `validate` stage (see `useIsLeavingValidate`). */
const LEAVE_VALIDATE_KEY = ['specs', 'leave-validate'] as const

/**
 * True from a request that takes this spec out of the `validate` stage until the
 * spec is read again. The editor of the spec goes away with the stage, so it
 * cannot take any text meanwhile. Such a request returns its invalidation from
 * `onSuccess`: without that, this would end before the stage changes.
 */
export function useIsLeavingValidate(specId: string): boolean {
  return (
    useIsMutating({
      mutationKey: LEAVE_VALIDATE_KEY,
      predicate: ({ state }) => {
        const variables = state.variables as string | { id: string } | undefined
        return (typeof variables === 'string' ? variables : variables?.id) === specId
      },
    }) > 0
  )
}

/** Starts with `LEAVE_VALIDATE_KEY`, so `useIsLeavingValidate` finds it too. */
const FEEDBACK_KEY = [...LEAVE_VALIDATE_KEY, 'feedback'] as const

/**
 * True while a message to this spec's agent is on its way, whichever component
 * sent it: the user can leave the chat and come back before the server answers.
 */
export function useIsSendingSpecFeedback(specId: string): boolean {
  return (
    useIsMutating({
      mutationKey: FEEDBACK_KEY,
      predicate: ({ state }) => (state.variables as { id: string } | undefined)?.id === specId,
    }) > 0
  )
}

export function useSpecFeedback() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationKey: FEEDBACK_KEY,
    mutationFn: ({ id, message }: { id: string; message: string }) =>
      specsApi.sendFeedback(id, message),
    onSuccess: (_data, { id }) => invalidateSpec(queryClient, id),
  })
}

/**
 * Stops a spec's agent. While it plans, the answer is `cancelled`. A spec that is implementing
 * answers `cancel_requested`: its run is still stopping, and the state changes when it ends.
 */
export function useCancelSpec() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => specsApi.cancel(id),
    onSuccess: ({ status }) =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: specKeys.all }),
        // The run being stopped is one of the spec's tasks
        status === 'cancel_requested' && queryClient.invalidateQueries({ queryKey: taskKeys.lists() }),
      ]),
    // Refused: the run had already ended, so show where the spec is. Not awaited: the reason shows at once
    onError: (_error, id) => void invalidateChain(queryClient, id),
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

/** Saves the user's edit of the proposed brief. The spec stays in the refine stage. */
export function useSaveBrief() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, brief }: { id: string; brief: string }) => specsApi.saveBrief(id, brief),
    onSuccess: (_data, { id }) => invalidateSpec(queryClient, id),
  })
}

export function useReopenBrief() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationKey: LEAVE_VALIDATE_KEY,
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
    mutationKey: LEAVE_VALIDATE_KEY,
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
