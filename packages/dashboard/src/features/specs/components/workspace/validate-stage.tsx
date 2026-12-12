'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useValidateSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE } from '../../hooks/use-spec-sse'
import { lastErrorMessage } from '../../lib/run-log'
import type { Spec } from '../../types'
import { AdjustConversation } from './adjust-conversation'
import { ConfirmedBrief } from './confirmed-brief'
import { GeneratedSpecView } from './generated-spec-view'
import { GeneratedTaskList } from './generated-task-list'
import { SpecRunLog } from './spec-run-log'
import { ValidationSummary } from './validation-summary'

interface ValidateStageProps {
  spec: Spec
}

/** Panel of the `validate` stage: validation result, spec document and tasks. */
export function ValidateStage({ spec }: ValidateStageProps) {
  const validate = useValidateSpec()
  // Live status: auto-validate starts right after generate, so the stream must reopen
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })

  const run = () => validate.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <div className="flex h-full min-h-0 flex-col gap-4 lg:flex-row">
      <div className="flex min-h-0 flex-1 flex-col gap-4">
        <MainStatus spec={spec} logs={logs} isPending={validate.isPending} onRetry={run} />
        <section aria-labelledby="spec-document-heading" className="space-y-3">
          <h3 id="spec-document-heading" className="text-sm font-medium">
            Spec document
          </h3>
          <GeneratedSpecView spec={spec} editable={spec.status !== 'generating'} />
        </section>
        <section aria-labelledby="validate-tasks-heading" className="space-y-3">
          <h3 id="validate-tasks-heading" className="text-sm font-medium">
            Tasks ({spec.generated_tasks.length})
          </h3>
          <GeneratedTaskList tasks={spec.generated_tasks} />
        </section>
      </div>
      <aside className="w-full shrink-0 space-y-4 lg:w-80" aria-label="Brief and adjustments">
        <ConfirmedBrief spec={spec} />
        <div className="h-80 rounded-lg border">
          <AdjustConversation spec={spec} />
        </div>
      </aside>
    </div>
  )
}

interface MainStatusProps {
  spec: Spec
  logs: ReturnType<typeof useSpecSSE>['logs']
  isPending: boolean
  onRetry: () => void
}

/** Block above the document per status: progress, failure, stopped or the validation result. */
function MainStatus({ spec, logs, isPending, onRetry }: MainStatusProps) {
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
        </div>
        <Button type="button" size="sm" disabled={isPending} onClick={onRetry}>
          Retry
        </Button>
      </div>
    )
  }
  return <ValidationSummary spec={spec} />
}
