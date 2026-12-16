'use client'

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useRouter } from '@tanstack/react-router'
import { taskKeys } from './query-keys'
import { invalidateTask as invalidateTaskQueries, refreshQueries } from './invalidate-task'
import { taskActionKey, taskFeedbackKey } from './use-running-actions'
import { toastActionError, toastMergeConflicts, toastPrCreated, toastWarnings } from '../utils/action-toasts'
import { ApiClientError, tasksApi, type MergeLocalInfo, type MergeLocallyResponse } from '@/lib/api-client'
import { toast } from 'sonner'
import { useDraftStore } from '@/stores/draft-store'
import { useTaskUIStore } from '../stores/task-ui-store'
import type { Task } from '../types'
import type { ActionResponse, RequestChangesResponse, PRMergedResponse, PRClosedResponse, CleanupWorktreeResponse } from '@/types/api'

export function getApproveTaskErrorMessage(error: Error): string {
  if (error instanceof ApiClientError) {
    switch (error.code) {
      case 'LOCAL_REPO_NO_ORIGIN':
        return 'No se pudo crear el PR: el repo local no tiene remote origin. Configuralo a GitHub/GitLab y reintenta.'
      case 'LOCAL_REPO_ORIGIN_IS_LOCAL':
        return 'No se pudo crear el PR: el remote origin apunta a una ruta local. Debe apuntar a GitHub o GitLab.'
      case 'LOCAL_REPO_PATH_NOT_FOUND':
        return 'No se pudo crear el PR: la ruta del repo local no existe. Vuelve a seleccionarlo desde Repos.'
      case 'LOCAL_REPO_INVALID':
        return 'No se pudo crear el PR: la carpeta seleccionada no es un repositorio Git valido.'
      case 'REMOTE_PROVIDER_NOT_SUPPORTED':
        return 'No se pudo crear el PR: el remote origin debe ser GitHub o GitLab.'
      default:
        break
    }
  }

  return `Failed to create the PR: ${error.message}`
}

/** Whether Merge locally is offered for a task, and what it would merge into what. */
export function mergeLocalKey(taskId: string) {
  return [...taskKeys.all, 'merge-local', taskId] as const
}

/**
 * Merge locally: for a standard task in review (local repo without GitHub/GitLab remote)
 * or a `spec_pr` card in review (local checkout). `info` is what it merges into what,
 * and only set while the server offers it.
 */
export function useMergeLocally(task: Pick<Task, 'id' | 'kind' | 'status'>) {
  const queryClient = useQueryClient()
  const inReview =
    (task.kind === 'standard' || task.kind === 'spec_pr') &&
    task.status === 'awaiting_review'

  const offer = useQuery({
    queryKey: mergeLocalKey(task.id),
    queryFn: (): Promise<MergeLocalInfo> => tasksApi.mergeLocalInfo(task.id),
    enabled: inReview,
  })

  const merge = useMutation({
    mutationKey: taskActionKey(task.id, 'merge_locally'),
    mutationFn: (): Promise<MergeLocallyResponse> => tasksApi.mergeLocally(task.id),
    onSuccess: (data) => {
      toast.success(data.message)
      toastWarnings(data.warnings)
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to merge locally: ${error.message}`)
    },
    // After a refusal too: the server puts the task back in review with the reason
    onSettled: () => invalidateTaskQueries(queryClient, task.id),
  })

  const info = inReview && offer.data?.available ? offer.data : undefined
  return { info, merge }
}

/** `kind` only changes what approving says: on a spec PR it creates the PR of the whole spec. */
export function useTaskActions(taskId: string, kind: Task['kind'] = 'standard') {
  const queryClient = useQueryClient()
  const router = useRouter()

  const invalidateTask = () => invalidateTaskQueries(queryClient, taskId)

  const execute = useMutation({
    mutationFn: (): Promise<ActionResponse> => tasksApi.execute(taskId),
    onSuccess: () => {
      toast.success('Task execution started')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to execute task: ${error.message}`)
    },
  })

  const approve = useMutation({
    mutationKey: taskActionKey(taskId, 'approve'),
    mutationFn: (): Promise<ActionResponse> => tasksApi.approve(taskId),
    onSuccess: (data) => {
      if (data.status === 'merge_conflicts') {
        toastMergeConflicts(data.message)
      } else if (kind === 'spec_pr') {
        toastPrCreated(data.pr_url)
      } else {
        toast.success('Task approved successfully')
        if (data.pr_url) {
          toast.info(`PR available at: ${data.pr_url}`)
        }
      }
      toastWarnings(data.warnings)
    },
    onError: (error: Error) => {
      toastActionError(
        error,
        kind === 'spec_pr' ? `Failed to create the PR: ${error.message}` : getApproveTaskErrorMessage(error),
      )
    },
    // After a failure too: the server may have moved the card before failing
    onSettled: invalidateTask,
  })

  const approvePlan = useMutation({
    mutationFn: (): Promise<ActionResponse> => tasksApi.approvePlan(taskId),
    onSuccess: () => {
      toast.success('Plan approved. Agent is implementing...')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to approve plan: ${error.message}`)
    },
  })

  const cancel = useMutation({
    mutationFn: (): Promise<ActionResponse> => tasksApi.cancel(taskId),
    onSuccess: ({ status }) => {
      if (status === 'cancel_requested') {
        // The cards of a spec chain: the server only asks the run to stop
        toast.info('Stopping the agent', { description: 'The card updates when its run ends.' })
      } else {
        toast.success('Task canceled')
      }
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to cancel task: ${error.message}`)
    },
  })

  const extend = useMutation({
    mutationFn: (): Promise<ActionResponse> => tasksApi.extend(taskId),
    onSuccess: (data) => {
      toast.success(data.message || 'Task timeout extended')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to extend task: ${error.message}`)
    },
  })

  const sendFeedback = useMutation({
    mutationKey: taskFeedbackKey(taskId),
    mutationFn: (message: string): Promise<ActionResponse> => tasksApi.feedback(taskId, message),
    onSuccess: () => {
      toast.success('Feedback sent to agent')
    },
    onError: (error: Error) => {
      toast.error(`Failed to send feedback: ${error.message}`)
    },
  })

  const requestChanges = useMutation({
    mutationFn: (feedback: string): Promise<RequestChangesResponse> => tasksApi.requestChanges(taskId, feedback),
    onSuccess: (data) => {
      toast.success(data.message || 'Changes requested')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to request changes: ${error.message}`)
    },
  })

  const markPRMerged = useMutation({
    mutationFn: (): Promise<PRMergedResponse> => tasksApi.markPRMerged(taskId),
    onSuccess: (data) => {
      toast.success(data.message || 'PR marked as merged')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to mark PR as merged: ${error.message}`)
    },
  })

  const markPRClosed = useMutation({
    mutationFn: (): Promise<PRClosedResponse> => tasksApi.markPRClosed(taskId),
    onSuccess: (data) => {
      toast.success(data.message || 'PR marked as closed')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to mark PR as closed: ${error.message}`)
    },
  })

  // Retry is the same as execute but with different messaging for failed tasks
  const retry = useMutation({
    mutationFn: (): Promise<ActionResponse> => tasksApi.execute(taskId),
    onSuccess: () => {
      toast.success('Retrying task execution')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to retry task: ${error.message}`)
    },
  })

  // Cleanup worktree - discards all previous agent work
  const cleanupWorktree = useMutation({
    mutationFn: (): Promise<CleanupWorktreeResponse> => tasksApi.cleanupWorktree(taskId),
    onSuccess: () => {
      toast.success('Worktree cleaned up. Ready for fresh start.')
      invalidateTask()
    },
    onError: (error: Error) => {
      toast.error(`Failed to cleanup worktree: ${error.message}`)
    },
  })

  // Delete task - permanently removes the task
  const deleteTask = useMutation({
    mutationFn: (): Promise<void> => tasksApi.delete(taskId),
    onSuccess: () => {
      // Close drawer immediately before any query invalidation
      useTaskUIStore.getState().closeDrawer()
      useDraftStore.getState().discard(`task-chat:${taskId}`)
      toast.success('Task deleted')
      queryClient.removeQueries({ queryKey: taskKeys.detail(taskId) })
      void refreshQueries(queryClient, [taskKeys.lists()])
      router.navigate({ to: '/board' })
    },
    onError: (error: Error) => {
      toast.error(`Failed to delete task: ${error.message}`)
    },
  })

  return { execute, approve, approvePlan, cancel, extend, sendFeedback, requestChanges, markPRMerged, markPRClosed, retry, cleanupWorktree, deleteTask }
}
