'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useIsLeavingValidate, useValidateSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE } from '../../hooks/use-spec-sse'
import { useTextEdit } from '../../hooks/use-text-edit'
import { lastErrorMessage } from '../../lib/run-log'
import { specText } from '../../lib/spec-text'
import { documentMark } from '../../lib/stage'
import type { Spec } from '../../types'
import { AdjustConversation } from './adjust-conversation'
import { ConfirmedBrief } from './confirmed-brief'
import { GeneratedSpecView } from './generated-spec-view'
import { GeneratedTaskList } from './generated-task-list'
import { SpecRunLog } from './spec-run-log'
import { PaneScroll, StagePanes, type StageTabProps } from './stage-panes'
import { UnsavedEditReason } from './unsaved-edit-reason'
import { ValidationSummary } from './validation-summary'

interface ValidateStageProps extends StageTabProps {
  spec: Spec
}

/** Panel of the `validate` stage: the adjust chat, next to the validation result, the spec and its tasks. */
export function ValidateStage({ spec, tab, onTabChange }: ValidateStageProps) {
  const validate = useValidateSpec()
  // Live status: auto-validate starts right after generate, so the stream must reopen
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })
  const isLeaving = useIsLeavingValidate(spec.id)
  const edit = useTextEdit(specText(spec))
  // While the agent runs, the same actions are blocked for that reason.
  const hasUnsavedEdit = edit.hasUnsavedChanges && spec.status !== 'generating'

  const run = () => validate.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <StagePanes
      tab={tab}
      onTabChange={onTabChange}
      documentLabel="Spec"
      documentMark={documentMark(spec)}
      chat={(openDocument) => (
        <AdjustConversation spec={spec} hasUnsavedEdit={hasUnsavedEdit} onOpenSpec={openDocument} />
      )}
      document={
        <PaneScroll aria-label="Spec" className="space-y-4">
          <ConfirmedBrief spec={spec} hasUnsavedEdit={hasUnsavedEdit} />
          <MainStatus
            spec={spec}
            logs={logs}
            isPending={validate.isPending}
            hasUnsavedEdit={hasUnsavedEdit}
            onRetry={run}
          />
          <section aria-labelledby="spec-document-heading" className="space-y-3">
            <h3 id="spec-document-heading" className="text-sm font-medium">
              Spec document
            </h3>
            <GeneratedSpecView spec={spec} edit={edit} isLocked={isLeaving} />
          </section>
          <section aria-labelledby="validate-tasks-heading" className="space-y-3">
            <h3 id="validate-tasks-heading" className="text-sm font-medium">
              Tasks ({spec.generated_tasks.length})
            </h3>
            <GeneratedTaskList tasks={spec.generated_tasks} />
          </section>
        </PaneScroll>
      }
    />
  )
}

interface MainStatusProps {
  spec: Spec
  logs: ReturnType<typeof useSpecSSE>['logs']
  isPending: boolean
  /** The spec has an edit that the actions here would throw away or ignore. */
  hasUnsavedEdit: boolean
  onRetry: () => void
}

/** Block above the document per status: progress, failure, stopped or the validation result. */
function MainStatus({ spec, logs, isPending, hasUnsavedEdit, onRetry }: MainStatusProps) {
  if (spec.status === 'generating') {
    return (
      <div className="space-y-3">
        <p className="text-sm text-muted-foreground">Checking the spec and tasks against the brief…</p>
        <SpecRunLog logs={logs} />
      </div>
    )
  }
  if (spec.status === 'failed' || spec.status === 'cancelled') {
    const failureReason = spec.status === 'failed' ? lastErrorMessage(logs) : undefined
    return (
      <div className="flex items-center justify-between gap-3 rounded-lg border p-4">
        <div className="min-w-0 space-y-1">
          <p className="text-sm text-muted-foreground">
            {spec.status === 'failed' ? 'Agent run failed' : 'Stopped'}
          </p>
          {failureReason && <p className="break-words text-sm text-destructive">{failureReason}</p>}
          {hasUnsavedEdit && <UnsavedEditReason id="retry-blocked-reason" document="spec" />}
        </div>
        <Button
          type="button"
          size="sm"
          disabled={isPending || hasUnsavedEdit}
          aria-describedby={hasUnsavedEdit ? 'retry-blocked-reason' : undefined}
          onClick={onRetry}
        >
          Retry
        </Button>
      </div>
    )
  }
  return <ValidationSummary spec={spec} hasUnsavedEdit={hasUnsavedEdit} />
}
