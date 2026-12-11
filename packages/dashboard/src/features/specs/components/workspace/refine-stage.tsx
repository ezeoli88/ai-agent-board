'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useRefineSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE, type SpecLogEntry } from '../../hooks/use-spec-sse'
import { getListHint, isNotStarted } from '../../lib/stage'
import { AttachmentsSection } from './attachments-section'
import { BriefChecklist } from './brief-checklist'
import { BriefReview } from './brief-review'
import { RefineConversation } from './refine-conversation'
import type { Spec } from '../../types'

interface RefineStageProps {
  spec: Spec
}

/** Panel of the `refine` stage: conversation, brief checklist, attachments and confirmation. */
export function RefineStage({ spec }: RefineStageProps) {
  const refine = useRefineSpec()
  // The stream reports status/complete/error and invalidates the detail and
  // the lists, so the new question or brief shows up without a reload.
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })

  const notStarted = isNotStarted(spec)
  const canRetry = spec.status === 'failed' || spec.status === 'cancelled'
  const isGenerating = spec.status === 'generating'
  const hint = getListHint(spec)
  const failureReason = spec.status === 'failed' ? lastErrorMessage(logs) : undefined
  const previousSpec = earlierSpecText(spec)

  const run = () => refine.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <div className="flex h-full min-h-0 flex-col gap-4 lg:flex-row">
      <div className="flex min-h-0 flex-1 flex-col gap-4">
        <BriefReview spec={spec} />
        {(notStarted || canRetry) && (
          <div className="flex items-center justify-between gap-3 rounded-lg border p-4">
            <div className="min-w-0 space-y-1">
              <p className="text-sm text-muted-foreground">{hint.text}</p>
              {failureReason && <p className="break-words text-sm text-destructive">{failureReason}</p>}
            </div>
            <Button type="button" size="sm" disabled={refine.isPending} onClick={run}>
              {notStarted ? 'Start refining' : 'Retry'}
            </Button>
          </div>
        )}
        {previousSpec && <PreviousSpec text={previousSpec} />}
        <div className="min-h-0 flex-1 rounded-lg border">
          <RefineConversation spec={spec} />
        </div>
      </div>
      <aside className="w-full shrink-0 space-y-6 lg:w-72" aria-label="Brief details">
        <BriefChecklist state={spec.brief_state} />
        <AttachmentsSection specId={spec.id} disabled={isGenerating} />
      </aside>
    </div>
  )
}

/**
 * The newest error the spec's stream reported (a failed run's reason), if
 * any. The server does not store it on the spec, so after a reload only its
 * generic replay message is known.
 */
function lastErrorMessage(logs: SpecLogEntry[]): string | undefined {
  for (let i = logs.length - 1; i >= 0; i--) {
    if (logs[i].level === 'error') return logs[i].message
  }
  return undefined
}

/**
 * Spec text written before the refine flow existed: the user's edit when
 * there is one, otherwise the agent's draft (as the legacy views showed it).
 */
function earlierSpecText(spec: Spec): string | undefined {
  return [spec.final_spec, spec.draft_spec].find((text) => !!text?.trim()) ?? undefined
}

/** Read-only, collapsed by default: the refine agent does not use this text. */
function PreviousSpec({ text }: { text: string }) {
  const [open, setOpen] = useState(false)
  return (
    <Collapsible open={open} onOpenChange={setOpen} className="shrink-0 rounded-lg border">
      <CollapsibleTrigger asChild>
        <Button type="button" variant="ghost" className="w-full justify-between px-4">
          <span className="text-sm font-medium">Previous spec</span>
          <ChevronDown
            className={cn('size-4 transition-transform motion-reduce:transition-none', open && 'rotate-180')}
            aria-hidden="true"
          />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent className="max-h-96 overflow-y-auto border-t px-4 py-3">
        <Markdown content={text} />
      </CollapsibleContent>
    </Collapsible>
  )
}
