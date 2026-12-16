'use client'

import { useEffect, useMemo, useState, useCallback, useRef } from 'react'
import { VisuallyHidden } from 'radix-ui'
import {
  ArrowLeft,
  GitCommitHorizontal,
  MessageCircle,
  ShieldAlert,
  WifiOff,
} from 'lucide-react'
import {
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetDescription,
} from '@/components/ui/sheet'
import { Button } from '@/components/ui/button'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { Skeleton } from '@/components/ui/skeleton'
import { StatusBadge } from '@/components/shared/status-badge'
import { toast } from 'sonner'
import { useTask } from '../hooks/use-task'
import { useTasks } from '../hooks/use-tasks'
import { useUpdateTask } from '../hooks/use-update-task'
import { useTaskStreamLost } from '../hooks/stream-connection'
import { useTaskUIStore, type DrawerTab } from '../stores/task-ui-store'
import { useSpecs } from '@/features/specs/hooks/use-specs'
import { TaskActions } from './task-actions'
import { AgentModelSelector } from './agent-model-selector'
import { InlineEdit } from './inline-edit'
import { TaskChat } from './task-chat'
import { SpecTaskInfo } from './spec-task-info'
import { SpecCommitsTab } from './spec-commits-tab'
import { AdversarialReviewTab } from './adversarial-review-tab'
import {
  getChainStatusBadgeOverride,
  isAdversarialReviewRunning,
  openAdversarialIssuesCount,
} from '../utils/spec-chain'
import { isTerminalStatus, isActiveStatus } from '../types'
import type { Task } from '../types'

/**
 * TaskDrawer - A right-side Sheet that shows a quick preview of a task
 * when clicking a card in the Board (Kanban) view.
 *
 * Displays task status, title, description, action buttons, and
 * a single chat view with inline diff when the agent completes.
 */
const MIN_WIDTH_PX = 512
const MAX_WIDTH_VW = 0.5

export function TaskDrawer() {
  const drawerTaskId = useTaskUIStore((state) => state.drawerTaskId)
  const drawerInitialTab = useTaskUIStore((state) => state.drawerInitialTab)
  const openDrawer = useTaskUIStore((state) => state.openDrawer)
  const clearDrawerTabIntent = useTaskUIStore((state) => state.clearDrawerTabIntent)
  const closeDrawer = useTaskUIStore((state) => state.closeDrawer)

  const isOpen = !!drawerTaskId
  const { data: task, isLoading } = useTask(drawerTaskId ?? '')
  // The task's event stream lost the server: what is shown may be stale, and an action would not reach it
  const connectionLost = useTaskStreamLost(drawerTaskId)

  const isChain = !!task && task.kind !== 'standard'
  const specId = isChain ? task.spec_id ?? undefined : undefined
  const { data: siblingTasks } = useTasks(
    specId ? { spec_id: specId } : {},
    { enabled: isOpen && !!specId },
  )
  const { data: specs } = useSpecs(
    task?.repository_id ? { repository_id: task.repository_id } : {},
    { enabled: isOpen && isChain },
  )
  const spec = specId ? specs?.find((s) => s.id === specId) : undefined

  const specTasks = useMemo(
    () =>
      (siblingTasks ?? [])
        .filter((t) => t.kind === 'spec_task')
        .sort((a, b) => (a.spec_order ?? 0) - (b.spec_order ?? 0)),
    [siblingTasks],
  )
  const prTask = useMemo(
    () =>
      task?.kind === 'spec_pr'
        ? task
        : (siblingTasks ?? []).find((t) => t.kind === 'spec_pr') ?? null,
    [task, siblingTasks],
  )

  const [activeTab, setActiveTab] = useState<DrawerTab>('chat')

  useEffect(() => {
    if (!drawerTaskId) return
    if (drawerInitialTab) {
      setActiveTab(drawerInitialTab)
      clearDrawerTabIntent()
    } else {
      setActiveTab('chat')
    }
  }, [drawerTaskId, drawerInitialTab, clearDrawerTabIntent])

  const openAiIssues = task?.kind === 'spec_pr' ? openAdversarialIssuesCount(task.adversarial_review) : 0
  const reviewRunning = task ? isAdversarialReviewRunning(task) : false
  const statusOverride = task ? getChainStatusBadgeOverride(task) : null
  const committedCount = specTasks.filter((t) => t.status === 'done').length

  // Resizable drawer width
  const [widthPx, setWidthPx] = useState(MIN_WIDTH_PX)
  const isDraggingRef = useRef(false)

  const handleResizeStart = useCallback((e: React.MouseEvent) => {
    e.preventDefault()
    isDraggingRef.current = true

    const onMouseMove = (ev: MouseEvent) => {
      if (!isDraggingRef.current) return
      const newWidth = window.innerWidth - ev.clientX
      const maxPx = window.innerWidth * MAX_WIDTH_VW
      setWidthPx(Math.min(Math.max(newWidth, MIN_WIDTH_PX), maxPx))
    }

    const onMouseUp = () => {
      isDraggingRef.current = false
      document.removeEventListener('mousemove', onMouseMove)
      document.removeEventListener('mouseup', onMouseUp)
    }

    document.addEventListener('mousemove', onMouseMove)
    document.addEventListener('mouseup', onMouseUp)
  }, [])

  // Close drawer when task is deleted (task disappears while drawer is open)
  useEffect(() => {
    if (isOpen && !isLoading && !task) {
      closeDrawer()
    }
  }, [isOpen, isLoading, task, closeDrawer])

  const handleOpenChange = (open: boolean) => {
    if (!open) {
      closeDrawer()
    }
  }

  // Unmounted as soon as it closes, without its slide-out. While a modal sheet animates out, Radix
  // keeps its overlay and `pointer-events: none` on the page, so a click in those 300ms (on New
  // Task, say, right after Escape) did nothing.
  if (!isOpen) return null

  return (
    <Sheet open onOpenChange={handleOpenChange}>
      <SheetContent
        side="right"
        className="max-w-full sm:max-w-full flex flex-col p-0 gap-0"
        style={{ width: widthPx }}
      >
        {/* Resize handle on the left edge */}
        <div
          onMouseDown={handleResizeStart}
          className="absolute left-0 top-0 bottom-0 w-1.5 cursor-col-resize z-50 group"
        >
          <div className="h-full w-full transition-colors bg-transparent group-hover:bg-border/60 group-active:bg-border" />
        </div>
        {isLoading || !task ? (
          <>
            <VisuallyHidden.Root>
              <SheetTitle>Loading task</SheetTitle>
            </VisuallyHidden.Root>
            <DrawerSkeleton />
          </>
        ) : (
          <>
            {/* Header */}
            <SheetHeader className="px-4 pt-4 pb-3 border-b space-y-3 flex-shrink-0">
              <div className="flex items-center justify-between gap-2 pr-8">
                <div className="flex items-center gap-2 min-w-0">
                  <StatusBadge
                    status={task.status}
                    label={statusOverride?.label}
                    variant={statusOverride?.variant}
                  />
                  {task.kind === 'spec_task' && prTask && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="h-6 px-2 text-xs text-muted-foreground"
                      onClick={() => openDrawer(prTask.id)}
                    >
                      <ArrowLeft className="mr-1 h-3 w-3" aria-hidden />
                      Volver al Spec
                    </Button>
                  )}
                </div>
              </div>
              <VisuallyHidden.Root>
                <SheetTitle>{task.title}</SheetTitle>
                <SheetDescription>Task details</SheetDescription>
              </VisuallyHidden.Root>
              {task.kind === 'spec_pr' && (
                <p className="text-sm font-semibold leading-snug text-foreground">{spec?.title ?? task.title}</p>
              )}
              {(task.kind === 'standard' || task.description.trim().length > 0) && (
                <DrawerDescription task={task} disabled={connectionLost} />
              )}
            </SheetHeader>

            {connectionLost && <ConnectionLostBanner />}

            {/* Actions: held while the server is out of reach */}
            <div className="px-4 py-2.5 border-b flex-shrink-0">
              <fieldset disabled={connectionLost} className="min-w-0">
                <TaskActions task={task} variant="compact" />
              </fieldset>
            </div>

            {/* Spec chain details (commit, files, branch, conflicts, verification): compact scroll region */}
            {task.kind !== 'standard' && (
              <div
                role="region"
                aria-label="Spec details"
                tabIndex={0}
                className="px-4 py-2.5 border-b flex-shrink-0 max-h-[26vh] overflow-y-auto"
              >
                <fieldset disabled={connectionLost} className="min-w-0">
                  <SpecTaskInfo task={task} />
                </fieldset>
              </div>
            )}

            {/* Agent / Model Selector: the server manages spec cards' agent config */}
            {task.kind === 'standard' && (
              <div className="px-4 py-3 border-b flex-shrink-0">
                <fieldset disabled={connectionLost} className="min-w-0">
                  <AgentModelSelector task={task} variant="compact" />
                </fieldset>
              </div>
            )}

            {/* Main content: unified tabs for Spec chain cards, direct chat for standard tasks */}
            {task.kind !== 'standard' ? (
              <Tabs
                value={activeTab}
                onValueChange={(v) => setActiveTab(v as DrawerTab)}
                className="flex flex-col flex-1 min-h-0 gap-0"
              >
                <div className="px-4 pt-1 pb-1.5 border-b bg-muted/20 flex-shrink-0 overflow-x-auto">
                  <TabsList variant="line" className="h-9 bg-transparent p-0 gap-2">
                    <TabsTrigger value="chat" className="gap-1.5 px-2 text-xs">
                      <MessageCircle className="h-3.5 w-3.5" aria-hidden />
                      Chat
                    </TabsTrigger>
                    <TabsTrigger value="commits" className="gap-1.5 px-2 text-xs">
                      <GitCommitHorizontal className="h-3.5 w-3.5" aria-hidden />
                      Commits{specTasks.length > 0 ? ` (${committedCount}/${specTasks.length})` : ''}
                    </TabsTrigger>
                    {task.kind === 'spec_pr' && (
                      <TabsTrigger value="review" className="gap-1.5 px-2 text-xs">
                        <ShieldAlert className="h-3.5 w-3.5" aria-hidden />
                        Revisión AI
                        {reviewRunning ? (
                          <span className="ml-0.5 h-2 w-2 rounded-full bg-purple-500 animate-pulse" />
                        ) : openAiIssues > 0 ? (
                          <span className="ml-0.5 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-400">
                            {openAiIssues}
                          </span>
                        ) : null}
                      </TabsTrigger>
                    )}
                  </TabsList>
                </div>

                <TabsContent
                  value="chat"
                  className="data-[state=inactive]:hidden data-[state=active]:flex flex-col flex-1 min-h-0 mt-0"
                >
                  {task.status === 'draft' ? (
                    <div className="flex items-center justify-center h-48 text-muted-foreground">
                      <p className="text-sm">Waiting for the chain to run this task.</p>
                    </div>
                  ) : (
                    <TaskChat
                      task={task}
                      readOnly={['done', 'failed'].includes(task.status)}
                      className="h-full"
                    />
                  )}
                </TabsContent>

                <TabsContent
                  value="commits"
                  className="data-[state=inactive]:hidden data-[state=active]:flex flex-col flex-1 min-h-0 mt-0"
                >
                  <SpecCommitsTab
                    currentTask={task}
                    specTasks={specTasks}
                    branchName={spec?.branch_name ?? task.branch_name}
                    targetBranch={spec?.base_branch ?? task.target_branch}
                    onOpenTaskLogs={(taskId) => openDrawer(taskId)}
                  />
                </TabsContent>

                {task.kind === 'spec_pr' && (
                  <TabsContent
                    value="review"
                    className="data-[state=inactive]:hidden data-[state=active]:flex flex-col flex-1 min-h-0 mt-0"
                  >
                    <AdversarialReviewTab
                      task={task}
                      disabled={connectionLost}
                      onSwitchToChat={() => setActiveTab('chat')}
                    />
                  </TabsContent>
                )}
              </Tabs>
            ) : (
              <div className="flex flex-col flex-1 min-h-0">
                {task.status === 'draft' ? (
                  <div className="flex items-center justify-center h-48 text-muted-foreground">
                    <p className="text-sm">Click Start to begin chatting with the agent.</p>
                  </div>
                ) : (
                  <TaskChat
                    task={task}
                    readOnly={['done', 'failed'].includes(task.status)}
                    className="h-full"
                  />
                )}
              </div>
            )}
          </>
        )}
      </SheetContent>
    </Sheet>
  )
}

/** The task's stream reconnects on its own. After a server restart it brings the task as failed, and why. */
function ConnectionLostBanner() {
  return (
    <div
      role="status"
      className="flex items-center gap-2 px-4 py-2 border-b flex-shrink-0 text-sm bg-amber-500/10 text-amber-800 dark:text-amber-300"
    >
      <WifiOff className="size-4 shrink-0" aria-hidden />
      <span>Connection lost. Reconnecting…</span>
    </div>
  )
}

/**
 * Editable description inside the drawer header.
 * Allows the user to edit the description and rebuild the spec.
 */
function DrawerDescription({ task, disabled }: { task: Task; disabled: boolean }) {
  const updateTaskMutation = useUpdateTask(task.id)

  const isEditable = !isTerminalStatus(task.status) && !isActiveStatus(task.status)

  const handleSaveDescription = async (newDescription: string) => {
    try {
      await updateTaskMutation.mutateAsync({
        description: newDescription,
        user_input: newDescription,
      })
      toast.success('Descripcion actualizada')
    } catch (error) {
      toast.error('Error al actualizar', {
        description: error instanceof Error ? error.message : 'Error inesperado',
      })
      throw error
    }
  }

  return (
    <InlineEdit
      value={task.description}
      onSave={handleSaveDescription}
      isSaving={updateTaskMutation.isPending}
      disabled={!isEditable || disabled}
      readOnly={task.kind !== 'standard'}
      multiline
      minLength={1}
      placeholder="Click para agregar descripcion..."
      displayClassName="text-sm leading-relaxed text-foreground whitespace-pre-wrap line-clamp-4"
      inputClassName="text-sm"
    />
  )
}

/**
 * Skeleton shown while task data is loading in the drawer.
 */
function DrawerSkeleton() {
  return (
    <div className="p-4 space-y-4">
      {/* Status badge and link */}
      <div className="flex items-center justify-between">
        <Skeleton className="h-5 w-20" />
        <Skeleton className="h-8 w-28" />
      </div>
      {/* Title */}
      <Skeleton className="h-5 w-3/4" />
      {/* Description */}
      <div className="space-y-2">
        <Skeleton className="h-4 w-full" />
        <Skeleton className="h-4 w-2/3" />
      </div>
      {/* Actions */}
      <div className="flex gap-2 pt-2">
        <Skeleton className="h-8 w-24" />
        <Skeleton className="h-8 w-24" />
      </div>
      {/* Tab area */}
      <div className="pt-4 space-y-3">
        <div className="flex gap-2">
          <Skeleton className="h-8 w-16" />
          <Skeleton className="h-8 w-20" />
        </div>
        <Skeleton className="h-48 w-full" />
      </div>
    </div>
  )
}
