'use client'

import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import {
  Play,
  XCircle,
  ExternalLink,
  RefreshCw,
  Loader2,
  GitMerge,
  MessageSquareWarning,
  Ban,
  Trash2,
  Pencil,
  GitCompareArrows,
  ListChecks,
  CheckCircle,
  MonitorUp,
  CheckCircle2,
  Undo2,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Textarea } from '@/components/ui/textarea'
import { Label } from '@/components/ui/label'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from '@/components/ui/alert-dialog'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from '@/components/ui/dialog'
import { toast } from 'sonner'
import { useBrowserNotifications } from '@/hooks/use-browser-notifications'
import { useMergeLocally, useTaskActions } from '../hooks/use-task-actions'
import { useStartTask } from '../hooks/use-start-task'
import { useOpenEditor } from '../hooks/use-open-editor'
import { useStartMerge } from '../hooks/use-start-merge'
import { useResolveConflicts } from '../hooks/use-resolve-conflicts'
import { useBackToReview } from '../hooks/use-back-to-review'
import { useMarkDone } from '../hooks/use-mark-done'
import { useRunChecks } from '../hooks/use-run-checks'
import { useRunningActions } from '../hooks/use-running-actions'
import { FeedbackForm } from './feedback-form'
import { EditTaskDialog } from './edit-task-dialog'
import { OpenEditorButton } from './open-editor-button'
import { RetryChainDialog } from '@/features/specs/components/workspace/retry-chain-dialog'
import { canOpenInEditor, isChainTask, isMergeRunning } from '../utils/spec-chain'
import type { Task, TaskStatus } from '../types'
import type { MergeLocalInfo } from '@/lib/api-client'

interface TaskActionsProps {
  task: Task
  variant?: 'full' | 'compact'
}

type ActionType =
  | 'execute'
  | 'approve'
  | 'merge_locally'
  | 'approve_plan'
  | 'cancel'
  | 'delete'
  | 'extend'
  | 'retry'
  | 'retry_chain'
  | 'view_pr'
  | 'request_changes'
  | 'mark_merged'
  | 'mark_closed'
  | 'start'
  | 'edit'
  | 'open_editor'
  | 'start_merge'
  | 'mark_resolved'
  | 'back_to_review'
  | 'mark_done'
  | 'run_checks'

/** Actions that ask in a dialog before running. Only these can be destructive. */
type ConfirmedAction = 'cancel' | 'delete' | 'mark_closed' | 'mark_done' | 'merge_locally'

/** Actions whose button opens a link or a dialog instead of running them. */
type IndirectAction = 'view_pr' | 'edit' | 'request_changes' | 'retry_chain' | ConfirmedAction

type ActionConfig = {
  label: string
  icon: React.ReactNode
  variant: 'default' | 'destructive' | 'outline' | 'secondary' | 'ghost' | 'link'
  isExternal?: boolean
  requiresInput?: boolean
  href?: string
} & (
  | { type: ConfirmedAction; isDestructive?: boolean }
  | { type: Exclude<IndirectAction, ConfirmedAction> }
  /** `pendingLabel` takes the label's place while the action runs. */
  | { type: Exclude<ActionType, IndirectAction>; pendingLabel: string }
)

interface ConfirmDialog {
  title: string
  description: string
  confirmLabel: string
  pendingLabel: string
  dismissLabel: string
}

const CONFIRM_DIALOGS: Record<ConfirmedAction, ConfirmDialog> = {
  cancel: {
    title: 'Cancel Task',
    description:
      "This stops the task. The changes made so far stay in the task's own worktree, not in your checkout, until you delete the task. A canceled task has no Retry, but a message in its chat starts the agent again on those changes.",
    confirmLabel: 'Cancel Task',
    pendingLabel: 'Canceling...',
    dismissLabel: 'Keep Task',
  },
  delete: {
    title: 'Delete Task',
    description: 'Are you sure you want to delete this task? This action cannot be undone.',
    confirmLabel: 'Delete Task',
    pendingLabel: 'Deleting...',
    dismissLabel: 'Cancel',
  },
  mark_closed: {
    title: 'Mark PR as closed?',
    description:
      'This only marks the task as canceled here. It does not close the PR: if it is still open on GitHub or GitLab, close it there.',
    confirmLabel: 'Mark as Closed',
    pendingLabel: 'Marking as closed...',
    dismissLabel: 'Keep Task',
  },
  mark_done: {
    title: 'Mark as done?',
    description:
      "This closes the spec without creating a PR. Nothing is merged or pushed: the spec branch stays as it is in your checkout, and merging it is up to you. This can't be undone here.",
    confirmLabel: 'Mark as Done',
    pendingLabel: 'Marking as done...',
    dismissLabel: 'Keep in Review',
  },
  merge_locally: {
    title: 'Merge locally?',
    description:
      "This merges the task's branch into its target branch in your local repository. Nothing is pushed, and the task is marked as done.",
    confirmLabel: 'Merge locally',
    pendingLabel: 'Merging...',
    dismissLabel: 'Keep in Review',
  },
}

/** Merge locally's dialog, naming what it merges into what, and where. */
function mergeLocallyDialog(
  info: Extract<MergeLocalInfo, { available: true }>,
  kind: Task['kind'],
): ConfirmDialog {
  const { task_branch, target_branch, repo_path } = info
  const description =
    kind === 'spec_pr'
      ? `This merges ${task_branch} into ${target_branch} of ${repo_path} and closes the spec. Nothing is pushed. If ${target_branch} is checked out there, its files are updated; otherwise switch to ${target_branch} with git when ready.`
      : `This merges ${task_branch} into ${target_branch} of ${repo_path}. If ${target_branch} is checked out there, its files are updated, so it must have no uncommitted changes. Nothing is pushed, and the task is marked as done.`
  return {
    ...CONFIRM_DIALOGS.merge_locally,
    description,
  }
}

/** Cancel on the cards of a spec chain, which work in the user's checkout and stay usable afterwards. */
const CHAIN_CANCEL_DIALOGS: Record<Exclude<Task['kind'], 'standard'>, ConfirmDialog> = {
  spec_task: {
    ...CONFIRM_DIALOGS.cancel,
    description:
      'This stops the task, and the next tasks of its spec do not start. The commits already made stay on the spec branch. The unfinished changes of this task stay uncommitted in your checkout, and you can Retry from here.',
  },
  spec_pr: {
    title: 'Stop the agent?',
    description:
      'This stops what is running on this card (its checks or your change request), and the card goes back to review. The commits already made stay on the spec branch. Any unfinished changes stay uncommitted in your checkout.',
    confirmLabel: 'Stop Agent',
    pendingLabel: 'Stopping...',
    dismissLabel: 'Keep Running',
  },
}

/** Mark as Closed on the Spec PR card, which closes its spec too. */
const SPEC_PR_CLOSED_DIALOG: ConfirmDialog = {
  ...CONFIRM_DIALOGS.mark_closed,
  description:
    "This cancels this card and closes its spec. It does not close the PR: if it is still open on GitHub or GitLab, close it there. The spec branch and its commits stay. This can't be undone here.",
}

function confirmDialogFor(type: ConfirmedAction, kind: Task['kind']): ConfirmDialog {
  if (type === 'cancel' && kind !== 'standard') return CHAIN_CANCEL_DIALOGS[kind]
  if (type === 'mark_closed' && kind === 'spec_pr') return SPEC_PR_CLOSED_DIALOG
  return CONFIRM_DIALOGS[type]
}

function asksFirst(action: ActionConfig): action is Extract<ActionConfig, { type: ConfirmedAction }> {
  return action.type in CONFIRM_DIALOGS
}

/** Takes Create PR's place on a repository with no GitHub or GitLab remote, where Create PR can't work. */
const MERGE_LOCALLY_ACTION: ActionConfig = {
  type: 'merge_locally',
  label: 'Merge locally',
  icon: <GitMerge className="h-4 w-4" />,
  variant: 'default',
}

function withMergeLocally(
  actions: ActionConfig[],
  kind: Task['kind'],
  info: Extract<MergeLocalInfo, { available: true }> | undefined,
): ActionConfig[] {
  if (!info) return actions
  if (kind === 'spec_pr' && info.has_hosted_remote) {
    // Hosted repo on Spec PR: keep Create PR primary and offer Merge locally right beside it
    const next: ActionConfig[] = []
    for (const action of actions) {
      next.push(action)
      if (action.type === 'approve') {
        next.push({ ...MERGE_LOCALLY_ACTION, variant: 'outline' })
      }
    }
    return next
  }
  return actions.map((action) => (action.type === 'approve' ? MERGE_LOCALLY_ACTION : action))
}

const CANCEL_ACTION: ActionConfig = {
  type: 'cancel',
  label: 'Cancel',
  icon: <XCircle className="h-4 w-4" />,
  variant: 'destructive',
  isDestructive: true,
}

const VIEW_PR_ACTIONS = (task: Task): ActionConfig[] =>
  task.pr_url
    ? [
        {
          type: 'view_pr',
          label: 'View PR',
          icon: <ExternalLink className="h-4 w-4" />,
          variant: 'outline',
          isExternal: true,
          href: task.pr_url,
        },
      ]
    : []

/**
 * Actions of the cards a spec chain owns. The server refuses edit, start, execute and
 * delete on them (409), so they are never offered; retrying goes through the chain.
 */
function getChainActions(task: Task): ActionConfig[] {
  if (task.kind === 'spec_task') {
    switch (task.status) {
      case 'coding':
        return [CANCEL_ACTION]
      case 'failed':
      case 'canceled':
        return [
          {
            type: 'retry_chain',
            label: 'Retry',
            icon: <RefreshCw className="h-4 w-4" />,
            variant: 'default',
          },
        ]
      default:
        return []
    }
  }

  switch (task.status) {
    case 'coding':
      return [CANCEL_ACTION]
    case 'awaiting_review':
      return [
        {
          type: 'approve',
          label: 'Create PR',
          pendingLabel: 'Creating PR...',
          icon: <GitMerge className="h-4 w-4" />,
          variant: 'default',
        },
        {
          type: 'run_checks',
          label: 'Run checks again',
          pendingLabel: 'Starting the checks...',
          icon: <ListChecks className="h-4 w-4" />,
          variant: 'outline',
        },
        {
          type: 'mark_done',
          label: 'Mark as Done',
          icon: <CheckCircle2 className="h-4 w-4" />,
          variant: 'outline',
        },
      ]
    case 'merge_conflicts':
      // No Cancel: nothing runs, and giving up the merge is the user's `git merge --abort`
      return [
        {
          type: 'start_merge',
          label: 'Resolve in VS Code',
          pendingLabel: 'Starting the merge...',
          icon: <MonitorUp className="h-4 w-4" />,
          variant: 'default',
        },
        {
          type: 'mark_resolved',
          label: 'Conflicts resolved',
          pendingLabel: 'Finishing the merge...',
          icon: <CheckCircle2 className="h-4 w-4" />,
          variant: 'outline',
        },
        {
          type: 'back_to_review',
          label: 'Back to review',
          pendingLabel: 'Going back...',
          icon: <Undo2 className="h-4 w-4" />,
          variant: 'ghost',
        },
      ]
    case 'pr_created':
      return [
        ...VIEW_PR_ACTIONS(task),
        {
          type: 'mark_merged',
          label: 'Mark as Merged',
          pendingLabel: 'Marking as merged...',
          icon: <GitMerge className="h-4 w-4" />,
          variant: 'default',
        },
        {
          type: 'mark_closed',
          label: 'Mark as Closed',
          icon: <Ban className="h-4 w-4" />,
          variant: 'destructive',
          isDestructive: true,
        },
      ]
    case 'done':
      return VIEW_PR_ACTIONS(task)
    default:
      return []
  }
}

function getActionsForStatus(task: Task): ActionConfig[] {
  if (isChainTask(task)) return getChainActions(task)
  const status = task.status

  const actionsByStatus: Record<TaskStatus, ActionConfig[]> = {
    // === New two-agent workflow statuses ===
    draft: [
      {
        type: 'edit',
        label: 'Edit Task',
        icon: <Pencil className="h-4 w-4" />,
        variant: 'outline',
      },
      {
        type: 'start',
        label: 'Start',
        pendingLabel: 'Starting...',
        icon: <Play className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'delete',
        label: 'Delete Task',
        icon: <Trash2 className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    refining: [
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    pending_approval: [
      {
        type: 'delete',
        label: 'Delete Task',
        icon: <Trash2 className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    approved: [], // Processing state, no actions
    coding: [
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    plan_review: [
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    review: [
      ...(task.pr_url
        ? [
            {
              type: 'view_pr' as const,
              label: 'View PR',
              icon: <ExternalLink className="h-4 w-4" />,
              variant: 'outline' as const,
              isExternal: true,
              href: task.pr_url,
            },
          ]
        : []),
      {
        type: 'request_changes',
        label: 'Request Changes',
        icon: <MessageSquareWarning className="h-4 w-4" />,
        variant: 'secondary',
        requiresInput: true,
      },
      {
        type: 'mark_merged',
        label: 'Mark as Merged',
        pendingLabel: 'Marking as merged...',
        icon: <GitMerge className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'mark_closed',
        label: 'Mark as Closed',
        icon: <Ban className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],

    merge_conflicts: [
      {
        type: 'open_editor',
        label: 'Abrir en VS Code',
        pendingLabel: 'Opening VS Code...',
        icon: <MonitorUp className="h-4 w-4" />,
        variant: 'outline',
      },
      {
        type: 'mark_resolved',
        label: 'Ya resolvi los conflictos',
        pendingLabel: 'Finishing the merge...',
        icon: <CheckCircle2 className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],

    // === Legacy statuses (backward compatibility) ===
    backlog: [
      {
        type: 'execute',
        label: 'Execute',
        pendingLabel: 'Starting...',
        icon: <Play className="h-4 w-4" />,
        variant: 'default',
      },
    ],
    planning: [
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    in_progress: [
      {
        type: 'cancel',
        label: 'Cancel',
        icon: <XCircle className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    awaiting_review: [
      {
        type: 'approve',
        label: 'Create PR',
        pendingLabel: 'Creating PR...',
        icon: <GitMerge className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'delete',
        label: 'Delete Task',
        icon: <Trash2 className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    pr_created: [
      ...(task.pr_url
        ? [
            {
              type: 'view_pr' as const,
              label: 'View PR',
              icon: <ExternalLink className="h-4 w-4" />,
              variant: 'outline' as const,
              isExternal: true,
              href: task.pr_url,
            },
          ]
        : []),
      {
        type: 'request_changes',
        label: 'Request Changes',
        icon: <MessageSquareWarning className="h-4 w-4" />,
        variant: 'secondary',
        requiresInput: true,
      },
      {
        type: 'mark_merged',
        label: 'Mark as Merged',
        pendingLabel: 'Marking as merged...',
        icon: <GitMerge className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'mark_closed',
        label: 'Mark as Closed',
        icon: <Ban className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],

    // === Shared statuses ===
    changes_requested: [
      {
        type: 'execute',
        label: 'Resume Work',
        pendingLabel: 'Resuming...',
        icon: <Play className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'mark_closed',
        label: 'Mark as Closed',
        icon: <Ban className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    done: task.pr_url
      ? [
          {
            type: 'view_pr',
            label: 'View PR',
            icon: <ExternalLink className="h-4 w-4" />,
            variant: 'outline',
            isExternal: true,
            href: task.pr_url,
          },
        ]
      : [],
    failed: [
      {
        type: 'retry',
        label: 'Retry',
        pendingLabel: 'Retrying...',
        icon: <RefreshCw className="h-4 w-4" />,
        variant: 'default',
      },
      {
        type: 'delete',
        label: 'Delete Task',
        icon: <Trash2 className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
    canceled: [
      {
        type: 'delete',
        label: 'Delete Task',
        icon: <Trash2 className="h-4 w-4" />,
        variant: 'destructive',
        isDestructive: true,
      },
    ],
  }

  return actionsByStatus[status] || []
}

/**
 * True when the task may have changes for its Diff page. A canceled or failed standard task keeps
 * what its run changed in its own worktree until it is deleted; its base commit is recorded once
 * that worktree exists, so a task that stopped before has nothing to show. Chain cards show only
 * what their commits stored, so a canceled or failed one has no Diff.
 */
function hasDiffToShow(task: Task): boolean {
  switch (task.status) {
    case 'draft':
    case 'backlog':
      return false
    case 'canceled':
    case 'failed':
      return task.kind === 'standard' && !!task.base_commit
    default:
      return true
  }
}

function RequestChangesDialog({
  onSubmit,
  isPending,
  disabled,
  compact,
}: {
  onSubmit: (feedback: string) => void
  isPending: boolean
  disabled: boolean
  compact?: boolean
}) {
  const [feedback, setFeedback] = useState('')
  const [open, setOpen] = useState(false)

  const handleSubmit = () => {
    if (feedback.trim()) {
      onSubmit(feedback.trim())
      setFeedback('')
      setOpen(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button
          variant="secondary"
          size={compact ? 'sm' : 'default'}
          className={compact ? '' : 'w-full justify-start'}
          disabled={disabled}
        >
          <MessageSquareWarning className="h-4 w-4" />
          Request Changes
        </Button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Request Changes</DialogTitle>
          <DialogDescription>
            Provide feedback for the agent. The agent will resume work to address your feedback.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4 py-4">
          <div className="space-y-2">
            <Label htmlFor="feedback">Feedback</Label>
            <Textarea
              id="feedback"
              placeholder="Describe the changes you'd like the agent to make..."
              value={feedback}
              onChange={(e) => setFeedback(e.target.value)}
              rows={4}
            />
          </div>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => setOpen(false)}>
            Cancel
          </Button>
          <Button onClick={handleSubmit} disabled={!feedback.trim() || isPending}>
            {isPending ? (
              <>
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                Submitting...
              </>
            ) : (
              'Submit Feedback'
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function TaskActions({ task, variant = 'full' }: TaskActionsProps) {
  const isCompact = variant === 'compact'
  const mergeLocally = useMergeLocally(task)
  const actions = withMergeLocally(getActionsForStatus(task), task.kind, mergeLocally.info)
  const { execute, approve, approvePlan, cancel, extend, requestChanges, markPRMerged, markPRClosed, retry, deleteTask } =
    useTaskActions(task.id, task.kind)
  const startTaskMutation = useStartTask()
  const { requestPermission } = useBrowserNotifications()
  const openEditorMutation = useOpenEditor(task.id)
  const startMergeMutation = useStartMerge(task.id)
  const resolveConflictsMutation = useResolveConflicts(task.id)
  const backToReviewMutation = useBackToReview(task.id)
  const markDoneMutation = useMarkDone(task.id)
  const runChecksMutation = useRunChecks(task.id)
  // Also the ones started before this component mounted: closing the drawer does not stop them
  const running = useRunningActions(task.id)
  const [isEditDialogOpen, setIsEditDialogOpen] = useState(false)
  const [isRetryChainOpen, setIsRetryChainOpen] = useState(false)
  const isChain = isChainTask(task)

  // Helper to check if any action is pending
  const isAnyActionPending =
    running.any ||
    execute.isPending ||
    approve.isPending ||
    mergeLocally.merge.isPending ||
    approvePlan.isPending ||
    cancel.isPending ||
    deleteTask.isPending ||
    extend.isPending ||
    requestChanges.isPending ||
    markPRMerged.isPending ||
    markPRClosed.isPending ||
    retry.isPending ||
    startTaskMutation.isPending ||
    openEditorMutation.isPending ||
    startMergeMutation.isPending ||
    resolveConflictsMutation.isPending ||
    backToReviewMutation.isPending ||
    markDoneMutation.isPending ||
    runChecksMutation.isPending

  // Helper to get the handler and pending state for each action type
  const getActionHandler = (type: ActionType) => {
    switch (type) {
      case 'execute':
        return { handler: () => { requestPermission(); execute.mutate() }, isPending: execute.isPending }
      case 'retry':
        return { handler: () => { requestPermission(); retry.mutate() }, isPending: retry.isPending }
      case 'approve':
        return { handler: () => approve.mutate(), isPending: approve.isPending }
      case 'merge_locally':
        return { handler: () => mergeLocally.merge.mutate(), isPending: mergeLocally.merge.isPending }
      case 'approve_plan':
        return { handler: () => approvePlan.mutate(), isPending: approvePlan.isPending }
      case 'cancel':
        return { handler: () => cancel.mutate(), isPending: cancel.isPending }
      case 'delete':
        return { handler: () => deleteTask.mutate(), isPending: deleteTask.isPending }
      case 'extend':
        return { handler: () => extend.mutate(), isPending: extend.isPending }
      case 'mark_merged':
        return { handler: () => markPRMerged.mutate(), isPending: markPRMerged.isPending }
      case 'mark_closed':
        return { handler: () => markPRClosed.mutate(), isPending: markPRClosed.isPending }
      case 'mark_done':
        return { handler: () => markDoneMutation.mutate(), isPending: markDoneMutation.isPending }
      case 'run_checks':
        return { handler: () => runChecksMutation.mutate(), isPending: runChecksMutation.isPending }
      case 'start':
        return {
          handler: () => { requestPermission(); startTaskMutation.mutate(task.id) },
          isPending: startTaskMutation.isPending,
        }
      case 'retry_chain':
        return { handler: () => setIsRetryChainOpen(true), isPending: false }
      case 'open_editor':
        return {
          handler: () => openEditorMutation.mutate(),
          isPending: openEditorMutation.isPending,
        }
      case 'start_merge':
        return {
          handler: () => startMergeMutation.mutate(),
          isPending: startMergeMutation.isPending,
        }
      case 'back_to_review':
        return {
          handler: () => backToReviewMutation.mutate(),
          isPending: backToReviewMutation.isPending,
        }
      case 'mark_resolved':
        return {
          handler: () => resolveConflictsMutation.mutate(),
          isPending: resolveConflictsMutation.isPending,
        }
      default:
        return { handler: () => {}, isPending: false }
    }
  }

  // Helper: button size and class based on variant
  const btnSize = isCompact ? 'sm' : 'default'
  const btnClass = isCompact ? '' : 'w-full justify-start'

  // Spec cards open the checkout from the drawer; with conflicts, "Resolve in VS Code" does it
  const showEditorButton = isCompact && isChain && canOpenInEditor(task) && task.status !== 'merge_conflicts'
  const editorButton = showEditorButton && (
    <OpenEditorButton
      onClick={() => openEditorMutation.mutate()}
      isPending={openEditorMutation.isPending || running.has('open_editor')}
      disabled={isAnyActionPending}
    />
  )

  // Show processing message for approved status (Dev Agent starting)
  if (task.status === 'approved') {
    // Merge locally holds a standard task in `approved` while it merges
    const working = isMergeRunning(task)
      ? 'Working on the merge...'
      : running.has('merge_locally')
        ? 'Merging locally...'
        : task.kind === 'spec_pr'
          ? 'Creating the pull request...'
          : 'Dev Agent is starting...'
    const content = (
      <div className="flex items-center gap-2 text-muted-foreground">
        <Loader2 className="h-4 w-4 animate-spin" />
        <span className="text-sm">{working}</span>
      </div>
    )
    if (isCompact) {
      return (
        <div className="flex flex-wrap items-center gap-3">
          {content}
          {editorButton}
        </div>
      )
    }
    return (
      <Card>
        <CardHeader>
          <CardTitle className="text-lg">Actions</CardTitle>
        </CardHeader>
        <CardContent>{content}</CardContent>
      </Card>
    )
  }

  // Show delete option for pending_approval (legacy status)
  if (task.status === 'pending_approval') {
    // Actions are handled by the standard rendering below
  }

  // Legacy refining state — just show cancel
  if (task.status === 'refining') {
    // Falls through to standard action rendering below
  }

  const showDiffButton = hasDiffToShow(task)

  // If no actions available (the compact variant still renders when it has a Diff or VS Code button to show)
  if (actions.length === 0 && !(isCompact && showDiffButton) && !showEditorButton) {
    if (isCompact) return null
    return (
      <Card>
        <CardHeader>
          <CardTitle className="text-lg">Actions</CardTitle>
        </CardHeader>
        <CardContent>
          <p className="text-sm text-muted-foreground">No actions available</p>
        </CardContent>
      </Card>
    )
  }

  // Render action buttons for the current status
  const renderActionButtons = () =>
    actions.map((action) => {
      const { handler, isPending: isPendingHere } = getActionHandler(action.type)
      const isPending = isPendingHere || running.has(action.type)

      // External link button
      if (action.isExternal && action.href) {
        return (
          <Button
            key={action.label}
            variant={action.variant}
            size={btnSize}
            className={btnClass}
            asChild
          >
            <a href={action.href} target="_blank" rel="noopener noreferrer">
              {action.icon}
              {action.label}
            </a>
          </Button>
        )
      }

      // Request changes with input dialog
      if (action.type === 'request_changes') {
        return (
          <RequestChangesDialog
            key={action.label}
            onSubmit={(feedback) => requestChanges.mutate(feedback)}
            isPending={requestChanges.isPending}
            disabled={isAnyActionPending}
            compact={isCompact}
          />
        )
      }

      // Edit task button
      if (action.type === 'edit') {
        return (
          <Button
            key={action.label}
            variant={action.variant}
            size={btnSize}
            className={btnClass}
            disabled={isAnyActionPending}
            onClick={() => setIsEditDialogOpen(true)}
          >
            {action.icon}
            {action.label}
          </Button>
        )
      }

      // Action that asks first, with AlertDialog
      if (asksFirst(action)) {
        const dialog =
          action.type === 'merge_locally' && mergeLocally.info
            ? mergeLocallyDialog(mergeLocally.info, task.kind)
            : confirmDialogFor(action.type, task.kind)
        return (
          <AlertDialog key={action.label}>
            <AlertDialogTrigger asChild>
              <Button
                variant={action.variant}
                size={btnSize}
                className={btnClass}
                disabled={isAnyActionPending}
              >
                {isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : action.icon}
                {isPending ? dialog.pendingLabel : action.label}
              </Button>
            </AlertDialogTrigger>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>{dialog.title}</AlertDialogTitle>
                <AlertDialogDescription>{dialog.description}</AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>{dialog.dismissLabel}</AlertDialogCancel>
                <AlertDialogAction
                  onClick={handler}
                  disabled={isPending}
                  variant={action.isDestructive ? 'destructive' : 'default'}
                >
                  {isPending ? (
                    <>
                      <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                      {dialog.pendingLabel}
                    </>
                  ) : (
                    dialog.confirmLabel
                  )}
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        )
      }

      // Regular button
      return (
        <Button
          key={action.label}
          variant={action.variant}
          size={btnSize}
          className={btnClass}
          disabled={isAnyActionPending}
          onClick={handler}
        >
          {isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : action.icon}
          {isPending && 'pendingLabel' in action ? action.pendingLabel : action.label}
        </Button>
      )
    })

  // Edit applies to standard tasks only; chain cards retry through their spec.
  const chainDialogs = isChain ? (
    task.spec_id && (
      <RetryChainDialog
        specId={task.spec_id}
        order={task.spec_order}
        open={isRetryChainOpen}
        onOpenChange={setIsRetryChainOpen}
      />
    )
  ) : (
    <EditTaskDialog task={task} open={isEditDialogOpen} onOpenChange={setIsEditDialogOpen} />
  )

  // Compact variant: flat flex layout, no Card wrapper
  if (isCompact) {
    return (
      <>
        <div className="flex flex-wrap gap-2">
          {showDiffButton && (
            <Button variant="outline" size="sm" asChild>
              <Link to="/diff/$taskId" params={{ taskId: task.id }}>
                <GitCompareArrows className="h-4 w-4" />
                Diff
              </Link>
            </Button>
          )}
          {editorButton}
          {renderActionButtons()}
        </div>
        {chainDialogs}
      </>
    )
  }

  // Full variant: Card wrapper (default)
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-lg">Actions</CardTitle>
      </CardHeader>
      <CardContent className="space-y-2">
        {renderActionButtons()}

        {/* Feedback form for in_progress status */}
        {task.status === 'in_progress' && <FeedbackForm task={task} />}
      </CardContent>

      {chainDialogs}
    </Card>
  )
}
