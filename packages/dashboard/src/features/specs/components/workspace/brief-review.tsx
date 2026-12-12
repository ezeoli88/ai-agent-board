'use client'

import { useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { useConfirmBrief } from '../../hooks/use-spec-actions'
import type { Spec } from '../../types'
import { PreviousSpec } from './previous-spec'
import { SecurityWarnings } from './security-warnings'
import { PaneScroll } from './stage-panes'

interface BriefReviewProps {
  /** A spec whose brief can be confirmed (see `isBriefReady`). */
  spec: Spec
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
export function BriefReview({ spec }: BriefReviewProps) {
  // Keyed on the brief: a new proposal starts at its top and discards an open edit.
  return <BriefEditor key={spec.brief ?? ''} spec={spec} />
}

function BriefEditor({ spec }: BriefReviewProps) {
  const [isEditing, setIsEditing] = useState(false)
  const [draft, setDraft] = useState('')
  const confirm = useConfirmBrief()

  const isBusy = spec.status === 'generating' || confirm.isPending
  const failedChange = FAILED_CHANGE[spec.status]

  const startEditing = () => {
    setDraft(spec.brief ?? '')
    setIsEditing(true)
  }

  const handleConfirm = () => {
    // null keeps the agent's brief as it is
    const edited = isEditing && draft !== spec.brief ? draft : null
    confirm.mutate(
      { id: spec.id, brief: edited },
      {
        onSuccess: () => setIsEditing(false),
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
          <p className="text-xs text-muted-foreground">
            This is the brief, not the spec yet. Confirm it to write the spec.
          </p>
          {failedChange && <p className="text-xs text-amber-700 dark:text-amber-400">{failedChange}</p>}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={isBusy}
            onClick={() => (isEditing ? setIsEditing(false) : startEditing())}
          >
            {isEditing ? 'Cancel edit' : 'Edit'}
          </Button>
          <Button type="button" size="sm" disabled={isBusy} onClick={handleConfirm}>
            Confirm and write spec
          </Button>
        </div>
      </div>
      {/* Many warnings scroll in their own box instead of leaving no room for the brief. */}
      <SecurityWarnings state={spec.brief_state} className="mx-4 my-2 max-h-20 shrink-0 overflow-y-auto" />
      <PaneScroll aria-labelledby="brief-review-heading" className="space-y-6">
        {isEditing ? (
          <Textarea
            aria-label="Brief"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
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
