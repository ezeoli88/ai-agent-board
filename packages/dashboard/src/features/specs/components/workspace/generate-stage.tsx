'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useGenerateSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE } from '../../hooks/use-spec-sse'
import { lastErrorMessage } from '../../lib/run-log'
import { documentMark } from '../../lib/stage'
import type { Spec } from '../../types'
import { AdjustConversation } from './adjust-conversation'
import { ConfirmedBrief } from './confirmed-brief'
import { GeneratedSpecView } from './generated-spec-view'
import { GeneratedTaskList } from './generated-task-list'
import { SpecRunLog } from './spec-run-log'
import { PaneScroll, StagePanes, type StageTabProps } from './stage-panes'

interface GenerateStageProps extends StageTabProps {
  spec: Spec
}

/**
 * Panel of the `generate` stage: the adjust chat, next to the run (or a way to
 * retry it) and the previous version.
 */
export function GenerateStage({ spec, tab, onTabChange }: GenerateStageProps) {
  const generate = useGenerateSpec()
  // Live status: the stream reopens when it turns `generating` (see useSpecSSE)
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })

  const hasPreviousVersion = !!(spec.final_spec ?? spec.draft_spec)?.trim() && spec.generated_tasks.length > 0
  const run = () => generate.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <StagePanes
      tab={tab}
      onTabChange={onTabChange}
      documentLabel="Spec"
      documentMark={documentMark(spec)}
      chat={(openDocument) => <AdjustConversation spec={spec} onOpenSpec={openDocument} />}
      document={
        <PaneScroll aria-label="Spec" className="space-y-4">
          <ConfirmedBrief spec={spec} />
          <RunStatus
            spec={spec}
            logs={logs}
            isPending={generate.isPending}
            onRun={run}
            generatingText="Writing the spec and its tasks…"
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
        </PaneScroll>
      }
    />
  )
}

interface RunStatusProps {
  spec: Spec
  logs: ReturnType<typeof useSpecSSE>['logs']
  isPending: boolean
  onRun: () => void
  generatingText: string
}

/** Block above the document per status: progress, failure, stopped or ready to run. */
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
    spec.status === 'failed' ? 'Agent run failed' : spec.status === 'cancelled' ? 'Stopped' : 'Ready to write the spec'
  const label = spec.status === 'failed' || spec.status === 'cancelled' ? 'Retry' : 'Write spec'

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
