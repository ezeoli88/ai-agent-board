'use client'

import { useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { useConfirmBrief } from '../../hooks/use-spec-actions'
import { isBriefReady } from '../../lib/stage'
import type { Spec } from '../../types'

interface BriefReviewProps {
  spec: Spec
}

/**
 * The brief the agent proposed: preview, optional edit, and confirmation.
 * Shown only once the brief can be confirmed (see `isBriefReady`).
 */
export function BriefReview({ spec }: BriefReviewProps) {
  if (!isBriefReady(spec)) return null
  // Keyed on the brief: a new proposal from the agent discards an open edit.
  return <BriefEditor key={spec.brief ?? ''} spec={spec} />
}

function BriefEditor({ spec }: BriefReviewProps) {
  const [isEditing, setIsEditing] = useState(false)
  const [draft, setDraft] = useState('')
  const confirm = useConfirmBrief()

  const isBusy = spec.status === 'generating' || confirm.isPending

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
    <section aria-labelledby="brief-review-heading" className="space-y-3 rounded-lg border p-4">
      <div className="flex items-center justify-between gap-2">
        <h3 id="brief-review-heading" className="text-sm font-medium">
          Proposed brief
        </h3>
        <div className="flex gap-2">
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
            Confirm brief
          </Button>
        </div>
      </div>
      {isEditing ? (
        <Textarea
          aria-label="Brief"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          className="min-h-48 font-mono text-sm"
        />
      ) : (
        <div className="prose prose-sm dark:prose-invert max-w-none">
          <Markdown content={spec.brief ?? ''} />
        </div>
      )}
    </section>
  )
}
