'use client'

import { useIsMutating, useMutationState } from '@tanstack/react-query'

const SCOPE = 'task-action'

type TrackedAction =
  | 'approve'
  | 'merge_locally'
  | 'open_editor'
  | 'start_merge'
  | 'mark_resolved'
  | 'back_to_review'
  | 'mark_done'
  | 'run_checks'
  | 'adversarial_review'

/** `mutationKey` of an action of a task's card, for `useRunningActions` to find it. */
export function taskActionKey(taskId: string, action: TrackedAction) {
  return [SCOPE, taskId, action] as const
}

/**
 * The actions of a task whose request is still running, even when the component that started
 * them is gone: closing the drawer does not stop them, and reopening it must not offer them again.
 */
export function useRunningActions(taskId: string) {
  // Filtered by task here, not in `filters`: those are only read again when a mutation changes
  const running = useMutationState({
    filters: { mutationKey: [SCOPE], status: 'pending' },
    select: (mutation) => mutation.options.mutationKey,
  }).filter((key) => key?.[1] === taskId)

  return {
    any: running.length > 0,
    has: (action: string) => running.some((key) => key?.[2] === action),
  }
}

/** `mutationKey` of a message to a task's agent. It is not one of the actions above: it does not block them. */
export function taskFeedbackKey(taskId: string) {
  return ['task-feedback', taskId] as const
}

/**
 * True while a message to the task's agent is on its way, also when the chat that sent it is gone.
 * Give the component a `key` with the task: the filter is only read again when a mutation changes.
 */
export function useIsSendingFeedback(taskId: string): boolean {
  return useIsMutating({ mutationKey: taskFeedbackKey(taskId) }) > 0
}
