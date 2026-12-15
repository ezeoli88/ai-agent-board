'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { useRefineSpec } from '../../hooks/use-spec-actions'
import { useIsUploadingSpecAttachments } from '../../hooks/use-spec-attachments'
import { useSpecSSE } from '../../hooks/use-spec-sse'
import { useTextEdit } from '../../hooks/use-text-edit'
import { lastErrorMessage } from '../../lib/run-log'
import { documentMark, getListHint, isNotStarted } from '../../lib/stage'
import { BriefChecklist } from './brief-checklist'
import { BriefReview } from './brief-review'
import { PreviousSpec } from './previous-spec'
import { RefineConversation } from './refine-conversation'
import { PaneScroll, StagePanes, type StageTabProps } from './stage-panes'
import type { Spec } from '../../types'

interface RefineStageProps extends StageTabProps {
  spec: Spec
}

/**
 * Panel of the `refine` stage: the conversation, next to what the agent still
 * needs to know or, once there is one, the brief. A brief stays there while the
 * agent asks about it, and can be confirmed when nothing is open (`isBriefReady`).
 */
export function RefineStage({ spec, tab, onTabChange }: RefineStageProps) {
  const refine = useRefineSpec()
  const isUploading = useIsUploadingSpecAttachments(spec.id)
  // The stream reports status/complete/error and invalidates the detail and
  // the lists, so the new question or brief shows up without a reload.
  const { logs } = useSpecSSE({ specId: spec.id, status: spec.status })
  const edit = useTextEdit(spec.brief ?? '')
  // While the agent runs, the same actions are blocked for that reason.
  const hasUnsavedEdit = edit.hasUnsavedChanges && spec.status !== 'generating'

  const notStarted = isNotStarted(spec)
  const canRetry = spec.status === 'failed' || spec.status === 'cancelled'
  const hint = getListHint(spec)
  const failureReason = spec.status === 'failed' ? lastErrorMessage(logs) : undefined

  const run = () => refine.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  const runNotice = (notStarted || canRetry) && (
    <div className="flex items-center justify-between gap-3">
      <div className="min-w-0 space-y-1">
        <p className="text-sm text-muted-foreground">{hint.text}</p>
        {failureReason && (
          // A long reason scrolls in its own box instead of leaving no room for the chat.
          <p className="max-h-24 overflow-y-auto text-sm break-words text-destructive">{failureReason}</p>
        )}
      </div>
      <Button
        type="button"
        size="sm"
        disabled={refine.isPending || isUploading || hasUnsavedEdit}
        // The reason is in the conversation, right below this notice.
        aria-describedby={hasUnsavedEdit ? 'chat-blocked-reason' : undefined}
        onClick={run}
      >
        {notStarted ? 'Clarify idea' : 'Retry'}
      </Button>
    </div>
  )

  return (
    <StagePanes
      tab={tab}
      onTabChange={onTabChange}
      documentLabel="Brief"
      documentMark={documentMark(spec)}
      chat={(openDocument) => (
        <RefineConversation
          spec={spec}
          logs={logs}
          notice={runNotice}
          isStarting={refine.isPending}
          hasUnsavedEdit={hasUnsavedEdit}
          onOpenBrief={openDocument}
        />
      )}
      document={
        spec.brief?.trim() || edit.isOpen ? (
          <BriefReview spec={spec} edit={edit} />
        ) : (
          <PaneScroll aria-label="Brief details" className="space-y-6">
            <BriefChecklist state={spec.brief_state} />
            <PreviousSpec spec={spec} />
          </PaneScroll>
        )
      }
    />
  )
}
