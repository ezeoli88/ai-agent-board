'use client'

import { useEffect, useRef, useCallback } from 'react'
import {
  MessageSquare,
  Loader2,
  Send,
  Keyboard,
  AlertCircle,
  Ban,
  WifiOff,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { cn } from '@/lib/utils'
import { ChatMessageBubble, ToolBadge } from '@/components/shared/chat'
import { useTaskChat } from '../hooks/use-task-chat'
import type { ChatEntry, RunStop } from '../hooks/use-task-chat'
import { useTaskActions } from '../hooks/use-task-actions'
import { useIsSendingFeedback } from '../hooks/use-running-actions'
import { takesMessagesWhileRunning } from '../utils/agent-messages'
import { isCancelMessage, RUN_CANCELED } from '../utils/cancellation'
import { useDraftText } from '@/stores/draft-store'
import { toast } from 'sonner'
import type { Task } from '../types'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'

interface TaskChatProps {
  task: Task
  readOnly?: boolean
  className?: string
}

// ============================================================================
// ChatInput
// ============================================================================

function ChatInput({ taskId, disabled, disabledReason, offline = false, onMessageSent, placeholder }: { taskId: string; disabled: boolean; disabledReason?: string; /** The server is out of reach: the text can be written, not sent. */ offline?: boolean; onMessageSent?: (content: string) => () => void; placeholder?: string }) {
  const { text: message, change: setMessage, removeSent } = useDraftText(`task-chat:${taskId}`)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const { sendFeedback } = useTaskActions(taskId)
  const isSending = useIsSendingFeedback(taskId)

  const canSubmit = message.trim().length > 0 && !isSending && !disabled && !offline

  const handleSubmit = useCallback(() => {
    if (!canSubmit) return
    const trimmed = message.trim()
    // Show the message in chat immediately (optimistic)
    const takeBack = onMessageSent?.(trimmed)
    // The promise, because the drawer can close before the server answers, and
    // TanStack Query skips the callbacks of `mutate` once this is unmounted.
    sendFeedback.mutateAsync(trimmed).then(
      () => {
        removeSent(message)
        textareaRef.current?.focus()
      },
      () => takeBack?.(), // The text stays in the box, and `useTaskActions` says why it failed
    )
  }, [canSubmit, message, removeSent, sendFeedback, onMessageSent])

  const handleKeyDown = useCallback((e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault()
      handleSubmit()
    }
  }, [handleSubmit])

  if (disabled) {
    if (disabledReason) {
      return (
        <div className="border-t bg-background px-4 py-3">
          <p className="text-sm text-muted-foreground text-center">{disabledReason}</p>
        </div>
      )
    }
    return null
  }

  return (
    <div className="border-t bg-background p-3 space-y-2">
      <div className="flex gap-2">
        <Textarea
          ref={textareaRef}
          value={message}
          onChange={(e) => setMessage(e.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={placeholder || "Send a message to the agent..."}
          disabled={isSending}
          className="min-h-[40px] max-h-[120px] resize-none text-sm"
          rows={1}
        />
        <Button
          size="icon"
          onClick={handleSubmit}
          disabled={!canSubmit}
          className="shrink-0 self-end"
        >
          {isSending ? (
            <Loader2 className="size-4 animate-spin" />
          ) : (
            <Send className="size-4" />
          )}
        </Button>
      </div>
      {offline ? (
        <div className="flex items-center gap-1.5 text-xs text-amber-700 dark:text-amber-300">
          <WifiOff className="size-3" />
          <span>Connection lost. Reconnecting…</span>
        </div>
      ) : (
        <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <Keyboard className="size-3" />
          <span>Enter to send · Shift+Enter for new line</span>
        </div>
      )}
    </div>
  )
}

// ============================================================================
// RunStopDivider
// ============================================================================

/** What a stop says, by why the run stopped and what the task became. */
function describeStop({ message, canceled, status }: RunStop): { title: string; detail?: string } {
  if (canceled) {
    return {
      title: message === RUN_CANCELED ? 'Run canceled' : 'Task canceled',
      detail: isCancelMessage(message) ? undefined : message,
    }
  }
  if (status === 'merge_conflicts') return { title: 'Merge conflicts', detail: message }
  // The task is back in review: a PR, a change request or the conflicts' resolution failed
  if (status === 'awaiting_review') return { title: 'Error', detail: message }
  return { title: 'Task failed', detail: message }
}

/**
 * Where a run stopped, in the chat's history. Muted: the banner above says why the task is stopped
 * now, and goes once it runs again; this stays.
 */
function RunStopDivider({ stop }: { stop: RunStop }) {
  const { title, detail } = describeStop(stop)
  const Icon = stop.canceled ? Ban : AlertCircle
  return (
    <div className="py-2">
      <div
        role="separator"
        aria-label={title}
        className="flex items-center gap-2 text-xs text-zinc-400 dark:text-zinc-500"
      >
        <span className="h-px flex-1 bg-zinc-700 dark:bg-zinc-300" />
        <Icon className="size-3.5 shrink-0" aria-hidden />
        <span className="font-medium">{title}</span>
        <span className="h-px flex-1 bg-zinc-700 dark:bg-zinc-300" />
      </div>
      {detail && (
        <p className="mt-1 px-6 text-center text-xs text-zinc-500 dark:text-zinc-500 whitespace-pre-wrap break-words line-clamp-3">
          {detail}
        </p>
      )}
    </div>
  )
}

// ============================================================================
// TaskChat (main component)
// ============================================================================

const TERMINAL_STATUSES = ['done', 'failed']
const RUNNING_STATUSES = ['planning', 'coding', 'in_progress']

/** Why the box is closed while an agent that takes no messages works, and what to do instead. */
const BUSY_REASONS: Record<Task['kind'], string> = {
  standard:
    "The agent can't take messages while it works: wait for it to finish, or cancel the task and then send your message.",
  // A spec task takes none after its run either
  spec_task:
    "The agent can't take messages while it works: once the Spec PR card is in review, ask for changes there.",
  spec_pr: "The agent can't take messages while it works: ask for changes when this card is in review.",
}

export function TaskChat({ task, readOnly = false, className }: TaskChatProps) {
  const scrollRef = useRef<HTMLDivElement>(null)
  const bottomRef = useRef<HTMLDivElement>(null)

  const isFailed = task.status === 'failed'
  const isDone = task.status === 'done'
  const isCanceled = task.status === 'canceled'
  const isTerminal = TERMINAL_STATUSES.includes(task.status)
  const isDraft = task.status === 'draft'
  const hasHistory = !isDraft
  const isSpecTask = task.kind === 'spec_task'
  const isSpecPr = task.kind === 'spec_pr'
  // Spec tasks only take messages while the agent runs (if it can: `isBusy`); the spec PR card also takes the
  // changes request (feedback) while it awaits review. Other statuses are read-only.
  const specCanChat = task.status === 'coding' || (isSpecPr && task.status === 'awaiting_review')
  const canChat = isSpecTask || isSpecPr ? specCanChat : !isDraft && !isTerminal
  const isBusy = RUNNING_STATUSES.includes(task.status) && !takesMessagesWhileRunning(task.agent_type)
  // A spec PR explains its conflicts next to the steps that resolve them (SpecTaskInfo)
  const showsError = isFailed || isCanceled || (task.status === 'merge_conflicts' && !isSpecPr)

  // Compute a reason to show when the chat input is disabled
  const disabledReason = isFailed
    ? 'The agent stopped due to an error. You can retry the task from the actions panel.'
    : isDone
      ? 'This task has been completed.'
      : isBusy
        ? BUSY_REASONS[task.kind]
        : undefined // input is hidden entirely for drafts

  // Custom placeholder for plan_review status
  const chatPlaceholder = isSpecPr && task.status === 'awaiting_review'
    ? 'Ask for changes on the whole branch…'
    : task.status === 'plan_review'
      ? 'Type to approve the plan and start implementation...'
      : undefined

  // The stream refreshes the task on each status it brings (`useTaskSSE`)
  const { entries, connectionLost, addUserMessage } = useTaskChat({
    taskId: task.id,
    enabled: hasHistory,
    taskStatus: task.status,
    onComplete: (prUrl) => {
      // A spec PR completes when its PR is created, and the button that created it says so
      if (isSpecPr) return
      toast.success('Task completed!', {
        description: prUrl ? `PR: ${prUrl}` : 'Task finished successfully',
      })
    },
    onError: (message) => {
      // One toast per task: the server can send two errors for one failure (a PR not created after its conflicts)
      toast.error('Task failed', { id: `task-failed-${task.id}`, description: message, duration: 8000 })
    },
  })

  // Auto-scroll to bottom on new entries
  useEffect(() => {
    if (bottomRef.current) {
      bottomRef.current.scrollIntoView({ behavior: 'smooth' })
    }
  }, [entries])

  const renderEntry = (entry: ChatEntry, index: number) => {
    if (entry.type === 'stop') {
      return <RunStopDivider key={entry.data.id} stop={entry.data} />
    }
    if (entry.type === 'message') {
      return (
        <ChatMessageBubble
          key={(entry.data as ChatMessageEvent).id + '-' + index}
          message={entry.data as ChatMessageEvent}
          isSpecRun={isSpecTask || isSpecPr}
        />
      )
    }
    return (
      <ToolBadge
        key={(entry.data as ToolActivityEvent).id + '-' + index}
        activity={entry.data as ToolActivityEvent}
      />
    )
  }

  // Determine empty state message
  const emptyStateMessage = isFailed
    ? 'The agent encountered an error before producing any output.'
    : canChat
      ? 'Waiting for agent output...'
      : isSpecTask || isSpecPr
        ? 'No agent output to show.' // Spec cards have no Start button
        : 'Click Start to begin chatting with the agent'

  return (
    <div className={cn('flex flex-col h-full', className)}>
      {/* Error banner when task has failed or has merge conflicts; without the red when the user canceled it */}
      {showsError && task.error && (
        <div
          className={cn(
            'flex items-start gap-2.5 border-b px-4 py-3 text-sm',
            isCanceled
              ? 'border-zinc-500/30 bg-zinc-800 dark:bg-zinc-200 text-zinc-300 dark:text-zinc-700'
              : 'border-red-500/30 bg-red-950/60 dark:bg-red-50 text-red-300 dark:text-red-700',
          )}
        >
          {isCanceled ? (
            <Ban className="size-4 shrink-0 mt-0.5" />
          ) : (
            <AlertCircle className="size-4 shrink-0 mt-0.5" />
          )}
          <div className="min-w-0 space-y-1">
            <p
              className={cn(
                'font-medium',
                isCanceled ? 'text-zinc-200 dark:text-zinc-800' : 'text-red-200 dark:text-red-800',
              )}
            >
              {task.status === 'merge_conflicts'
                ? 'Merge Conflicts'
                : isCanceled
                  ? 'Task canceled'
                  : 'Task failed'}
            </p>
            <p className="whitespace-pre-wrap break-words">{task.error}</p>
          </div>
        </div>
      )}

      {/* Chat messages area -- dark bg in light theme, light bg in dark theme */}
      <div
        ref={scrollRef}
        className="flex-1 overflow-y-auto bg-zinc-900 dark:bg-zinc-100"
      >
        <div className="p-3 space-y-0.5">
          {entries.length === 0 ? (
            <div className="flex flex-col items-center justify-center h-48 text-zinc-400 dark:text-zinc-500">
              {isFailed ? (
                <AlertCircle className="size-8 mb-3 opacity-40" />
              ) : (
                <MessageSquare className="size-8 mb-3 opacity-40" />
              )}
              <p className="text-sm">{emptyStateMessage}</p>
            </div>
          ) : (
            entries.map(renderEntry)
          )}
          <div ref={bottomRef} />
        </div>
      </div>

      {/* Chat input or disabled reason */}
      {!readOnly && (
        <ChatInput
          key={task.id}
          taskId={task.id}
          disabled={!canChat || isBusy}
          disabledReason={disabledReason}
          offline={connectionLost}
          onMessageSent={addUserMessage}
          placeholder={chatPlaceholder}
        />
      )}
    </div>
  )
}
