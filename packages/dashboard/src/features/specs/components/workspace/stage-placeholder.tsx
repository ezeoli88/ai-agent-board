'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Markdown } from '@/components/shared/markdown'
import { useReopenBrief } from '../../hooks/use-spec-actions'
import type { Spec } from '../../types'

interface StagePlaceholderProps {
  spec: Spec
}

/**
 * Panel for the `generate` and `validate` stages until they get their own UI:
 * the confirmed brief and a way back to refine it.
 */
export function StagePlaceholder({ spec }: StagePlaceholderProps) {
  const reopen = useReopenBrief()
  // El servidor rechaza reabrir mientras corre un agente
  const isBusy = reopen.isPending || spec.status === 'generating'

  return (
    <div className="mx-auto w-full max-w-3xl space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-dashed p-4">
        <p className="text-sm text-muted-foreground">Generate and Validate arrive in the next phase.</p>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={isBusy}
          onClick={() => reopen.mutate(spec.id, { onError: (err) => toast.error(err.message) })}
        >
          Edit brief
        </Button>
      </div>
      <section aria-labelledby="confirmed-brief-heading" className="space-y-3 rounded-lg border p-4">
        <h3 id="confirmed-brief-heading" className="text-sm font-medium">
          Confirmed brief
        </h3>
        {spec.brief ? (
          <div className="prose prose-sm dark:prose-invert max-w-none">
            <Markdown content={spec.brief} />
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">This spec has no brief recorded.</p>
        )}
      </section>
    </div>
  )
}
