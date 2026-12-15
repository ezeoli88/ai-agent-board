'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { useConfirmBrief, useSaveBrief } from '../../hooks/use-spec-actions'
import type { TextEdit } from '../../hooks/use-text-edit'
import { isBriefReady } from '../../lib/stage'
import type { Spec } from '../../types'
import { PreviousSpec } from './previous-spec'
import { SecurityWarnings } from './security-warnings'
import { PaneScroll } from './stage-panes'

interface BriefReviewProps {
  spec: Spec
  /** The user's edit of the brief. */
  edit: TextEdit
}

/**
 * A run that did not end leaves the earlier brief in place, and it can still be
 * confirmed: the user has to know that it is not the one they asked for.
 */
const FAILED_CHANGE: Partial<Record<Spec['status'], string>> = {
  failed: 'The agent run failed, so your last change is not in this brief. Retry it in the chat.',
  cancelled: 'The agent was stopped, so your last change is not in this brief. Retry it in the chat.',
}

/**
 * The brief the agent proposed, as the document pane of the refine stage:
 * preview, optional edit, and confirmation. The title, the actions and the
 * security warnings stay in place while the brief scrolls.
 */
export function BriefReview({ spec, edit }: BriefReviewProps) {
  const save = useSaveBrief()
  const confirm = useConfirmBrief()

  const isSending = save.isPending || confirm.isPending
  const isBusy = spec.status === 'generating' || isSending
  const canSave = edit.hasUnsavedChanges && edit.draft.trim().length > 0 && !isBusy
  const failedChange = FAILED_CHANGE[spec.status]
  const isReady = isBriefReady(spec)
  // While the agent runs, the brief waits for that and not for the user.
  const hasOpenQuestions = !isReady && spec.status !== 'generating'

  const handleSave = () => {
    save.mutate(
      { id: spec.id, brief: edit.draft },
      {
        onSuccess: () => {
          toast.success('Brief saved.')
          edit.close()
        },
        onError: (err) => toast.error(err.message),
      },
    )
  }

  const handleConfirm = () => {
    confirm.mutate(
      // null keeps the stored brief as it is
      { id: spec.id, brief: edit.hasUnsavedChanges ? edit.draft : null },
      {
        onSuccess: edit.close,
        onError: (err) => toast.error(err.message),
      },
    )
  }

  return (
    <>
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b px-4 py-3">
        <div className="min-w-0 flex-1 basis-56 space-y-0.5">
          <h3 id="brief-review-heading" className="text-sm font-medium">
            Proposed brief
          </h3>
          <p id="brief-review-next-step" className="text-xs text-muted-foreground">
            {hasOpenQuestions
              ? 'The brief still has open questions. Answer them in the chat before you confirm it.'
              : 'This is the brief, not the spec yet. Confirm it to write the spec.'}
          </p>
          {failedChange && <p className="text-xs text-amber-700 dark:text-amber-400">{failedChange}</p>}
          {edit.isOpen && (
            // Mounted with the editor: a screen reader announces a change of text, not a new element.
            <p role="status" className="text-xs text-amber-700 empty:sr-only dark:text-amber-400">
              {edit.isOutdated &&
                'The brief changed since you started editing. Saving or confirming your edit replaces the new version.'}
            </p>
          )}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={isBusy}
            onClick={edit.isOpen ? edit.close : edit.open}
          >
            {edit.isOpen ? 'Cancel' : 'Edit'}
          </Button>
          {edit.isOpen && (
            <Button type="button" size="sm" variant="outline" disabled={!canSave} onClick={handleSave}>
              Save
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            disabled={isBusy || !isReady}
            aria-describedby={hasOpenQuestions ? 'brief-review-next-step' : undefined}
            onClick={handleConfirm}
          >
            Confirm and write spec
          </Button>
        </div>
      </div>
      {/* Many warnings scroll in their own box instead of leaving no room for the brief. */}
      <SecurityWarnings state={spec.brief_state} className="mx-4 my-2 max-h-20 shrink-0 overflow-y-auto" />
      {/* Keyed on the brief: a new one starts at its top. */}
      <PaneScroll key={edit.baseText} aria-labelledby="brief-review-heading" className="space-y-6">
        {edit.isOpen ? (
          <Textarea
            aria-label="Brief"
            value={edit.draft}
            onChange={(e) => edit.change(e.target.value)}
            readOnly={isSending}
            className="min-h-48 font-mono text-sm"
          />
        ) : (
          <Markdown content={spec.brief ?? ''} />
        )}
        <PreviousSpec spec={spec} />
      </PaneScroll>
    </>
  )
}
