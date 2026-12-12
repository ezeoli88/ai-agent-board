'use client'

import { AlertTriangle, PanelRightOpen } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Markdown } from '@/components/shared/markdown'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { Spec } from '../../types'
import { ChainProgress } from './chain-progress'

interface SentStageProps {
  spec: Spec
}

/**
 * Panel for `sent` and `closed` specs. Today these are legacy specs that were
 * sent to code as a single task: the spec document plus a way to open that task.
 */
export function SentStage({ spec }: SentStageProps) {
  const openTaskDrawer = useTaskUIStore((state) => state.openDrawer)
  // final_spec is the user's edit; without one, the agent's draft
  const specDocument = spec.final_spec ?? spec.draft_spec
  const taskId = spec.task_id
  // A spec sent as a chain has a branch; legacy specs keep the single-task view.
  const isChain = !!spec.branch_name

  return (
    <div className="mx-auto w-full max-w-3xl space-y-4">
      {isChain ? (
        <ChainProgress spec={spec} />
      ) : taskId ? (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4">
          <p className="text-sm text-muted-foreground">
            {spec.stage === 'closed' ? 'This spec is done.' : 'This spec was sent to Tasks.'}
          </p>
          {/* The task drawer is mounted on the specs pages, so the task opens here. */}
          <Button type="button" size="sm" variant="outline" onClick={() => openTaskDrawer(taskId)}>
            <PanelRightOpen className="h-4 w-4" aria-hidden="true" />
            View task
          </Button>
        </div>
      ) : (
        <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 p-4 text-sm">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
          <p>This spec is marked as {spec.stage}, but no task is linked to it.</p>
        </div>
      )}
      <section aria-labelledby="spec-document-heading" className="space-y-3 rounded-lg border p-4">
        <h3 id="spec-document-heading" className="text-sm font-medium">
          Spec
        </h3>
        {specDocument ? (
          <div className="prose prose-sm dark:prose-invert max-w-none">
            <Markdown content={specDocument} />
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">This spec has no document.</p>
        )}
      </section>
    </div>
  )
}
