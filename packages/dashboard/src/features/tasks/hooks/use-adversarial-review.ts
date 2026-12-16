'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { tasksApi, type RunAdversarialReviewRequest, type RunAdversarialReviewResponse } from '@/lib/api-client'
import { toast } from 'sonner'
import type { Task } from '../types'
import { toastActionError } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

/**
 * Starts a read-only adversarial code review on a spec PR card awaiting review.
 */
export function useRunAdversarialReview(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'adversarial_review'),
    mutationFn: (body?: RunAdversarialReviewRequest): Promise<RunAdversarialReviewResponse> =>
      tasksApi.runAdversarialReview(taskId, body),
    onSuccess: () => {
      toast.success('Revisión adversarial iniciada')
    },
    onError: (error: Error) => {
      toastActionError(error, `No se pudo iniciar la revisión adversarial: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}

/**
 * Toggles the `resolved` state of one finding from an adversarial code review.
 */
export function useToggleAdversarialFinding(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationFn: ({ findingId, resolved }: { findingId: string; resolved: boolean }): Promise<Task> =>
      tasksApi.patchAdversarialFinding(taskId, findingId, resolved),
    onError: (error: Error) => {
      toast.error(`No se pudo actualizar el hallazgo: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
