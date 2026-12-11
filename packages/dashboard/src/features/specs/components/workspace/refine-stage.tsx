'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useRefineSpec } from '../../hooks/use-spec-actions'
import { useSpecSSE } from '../../hooks/use-spec-sse'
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
  // El stream avisa de status/complete/error e invalida el detalle y las listas,
  // así la nueva pregunta o el brief aparecen sin recargar.
  useSpecSSE({ specId: spec.id, status: spec.status })

  const notStarted = isNotStarted(spec)
  const canRetry = spec.status === 'failed' || spec.status === 'cancelled'
  const isGenerating = spec.status === 'generating'
  const hint = getListHint(spec)

  const run = () => refine.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  return (
    <div className="flex h-full min-h-0 flex-col gap-4 lg:flex-row">
      <div className="flex min-h-0 flex-1 flex-col gap-4">
        <BriefReview spec={spec} />
        {(notStarted || canRetry) && (
          <div className="flex items-center justify-between gap-3 rounded-lg border p-4">
            <p className="text-sm text-muted-foreground">{hint.text}</p>
            <Button type="button" size="sm" disabled={refine.isPending} onClick={run}>
              {notStarted ? 'Start refining' : 'Retry'}
            </Button>
          </div>
        )}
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
