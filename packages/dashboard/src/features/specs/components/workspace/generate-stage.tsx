'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useGenerateSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE } from '../../hooks/use-spec-sse'
import { lastErrorMessage } from '../../lib/run-log'
import type { Spec } from '../../types'
import { AdjustConversation } from './adjust-conversation'
import { ConfirmedBrief } from './confirmed-brief'
import { GeneratedSpecView } from './generated-spec-view'
import { GeneratedTaskList } from './generated-task-list'
import { SpecRunLog } from './spec-run-log'

interface GenerateStageProps {
  spec: Spec
}

/** Panel of the `generate` stage: run (or retry) the generation and review the previous version. */
export function GenerateStage({ spec }: GenerateStageProps) {
  const generate = useGenerateSpec()
  // Live status: the stream reopens when it turns `generating` (see useSpecSSE)
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })

  const hasPreviousVersion = !!(spec.final_spec ?? spec.draft_spec)?.trim() && spec.generated_tasks.length > 0
  const run = () => generate.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <div className="flex h-full min-h-0 flex-col gap-4 lg:flex-row">
      <div className="flex min-h-0 flex-1 flex-col gap-4">
        <RunStatus
          spec={spec}
          logs={logs}
          isPending={generate.isPending}
          onRun={run}
          generatingText="Breaking the brief into a spec and tasks…"
        />
        {hasPreviousVersion && (
          <section aria-labelledby="previous-version-heading" className="space-y-3">
            <h3 id="previous-version-heading" className="text-sm font-medium">
              Previous version
            </h3>
            <GeneratedSpecView spec={spec} editable={false} />
            <GeneratedTaskList tasks={spec.generated_tasks} />
          </section>
        )}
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

interface RunStatusProps {
  spec: Spec
  logs: ReturnType<typeof useSpecSSE>['logs']
  isPending: boolean
  onRun: () => void
  generatingText: string
}

/** Main-column block per status: progress, failure, stopped or ready to run. */
function RunStatus({ spec, logs, isPending, onRun, generatingText }: RunStatusProps) {
  if (spec.status === 'generating') {
    return (
      <div className="space-y-3">
        <p className="text-sm text-muted-foreground">{generatingText}</p>
        <SpecRunLog logs={logs} />
      </div>
    )
  }

  const failureReason = spec.status === 'failed' ? lastErrorMessage(logs) : undefined
  const message =
    spec.status === 'failed' ? 'Agent run failed' : spec.status === 'cancelled' ? 'Stopped' : 'Ready to generate'
  const label = spec.status === 'failed' || spec.status === 'cancelled' ? 'Retry' : 'Generate'

  return (
    <div className="flex items-center justify-between gap-3 rounded-lg border p-4">
      <div className="min-w-0 space-y-1">
        <p className="text-sm text-muted-foreground">{message}</p>
        {failureReason && <p className="break-words text-sm text-destructive">{failureReason}</p>}
      </div>
      <Button type="button" size="sm" disabled={isPending} onClick={onRun}>
        {label}
      </Button>
    </div>
  )
}
