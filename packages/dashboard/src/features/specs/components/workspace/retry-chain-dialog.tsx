'use client'

import { useId, useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { ApiClientError } from '@/lib/api-client'
import { useResumeChain } from '../../hooks/use-spec-actions'
import { DirtyTreeBox } from './dirty-tree-box'

const KEEP_CHANGES_LABEL = 'Keep the current changes in my checkout'

/** The server's refusal when the repository's folder does not exist; it has no code and no advice. */
const NO_CHECKOUT = 'The repository has no local checkout'

/** The server refused (4xx): its message says why, unlike a failure (5xx) or a lost connection. */
function isRefusal(error: Error): error is ApiClientError {
  return error instanceof ApiClientError && error.statusCode >= 400 && error.statusCode < 500
}

/** `T001`-style label from a task's `spec_order`. */
export function chainTaskLabel(order: number | null | undefined): string {
  return `T${String(order ?? 0).padStart(3, '0')}`
}

interface RetryChainDialogProps {
  specId: string
  /** `spec_order` of the task being retried; shown as "Retry T{nnn}". */
  order: number | null
  open: boolean
  onOpenChange: (open: boolean) => void
}

/**
 * Resumes a failed or stopped chain, optionally with a note for the agent.
 * Without "keep changes" the checkout must be clean (the server answers 409 DIRTY_TREE).
 * A refusal is about something to fix first, so it stays in the dialog.
 */
export function RetryChainDialog({ specId, order, open, onOpenChange }: RetryChainDialogProps) {
  const resume = useResumeChain()
  const [note, setNote] = useState('')
  const [keepChanges, setKeepChanges] = useState(false)
  const [refusal, setRefusal] = useState<ApiClientError | null>(null)
  const noteId = useId()
  const keepId = useId()
  const label = chainTaskLabel(order)

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      setRefusal(null)
      setNote('')
      setKeepChanges(false)
    }
    onOpenChange(next)
  }

  const submit = () => {
    setRefusal(null)
    const trimmed = note.trim()
    resume.mutate(
      { id: specId, note: trimmed || undefined, keep_changes: keepChanges },
      {
        // A 200 can still leave the spec failed (the agent could not start): the stored state shows.
        onSuccess: () => {
          setNote('')
          setKeepChanges(false)
          onOpenChange(false)
        },
        onError: (err) => {
          if (isRefusal(err)) {
            setRefusal(err)
          } else {
            toast.error(err.message)
          }
        },
      },
    )
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Retry {label}</DialogTitle>
          <DialogDescription>The agent continues from this task on the spec branch.</DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <div className="space-y-1.5">
            <label htmlFor={noteId} className="text-sm font-medium">
              Note for the agent (optional)
            </label>
            <Textarea id={noteId} value={note} onChange={(e) => setNote(e.target.value)} rows={3} />
          </div>
          <div className="space-y-1">
            <div className="flex items-center gap-2">
              <input
                id={keepId}
                type="checkbox"
                checked={keepChanges}
                onChange={(e) => setKeepChanges(e.target.checked)}
                aria-describedby={`${keepId}-hint`}
                className="size-4"
              />
              <label htmlFor={keepId} className="text-sm">
                {KEEP_CHANGES_LABEL}
              </label>
            </div>
            <p id={`${keepId}-hint`} className="pl-6 text-xs text-muted-foreground">
              Without it, your checkout must be clean.
            </p>
          </div>
          {refusal &&
            (refusal.code === 'DIRTY_TREE' ? (
              <DirtyTreeBox
                files={refusal.details?.files ?? []}
                help={`Commit them (they stay in the spec branch), stash them, or tick "${KEEP_CHANGES_LABEL}" above. Then retry.`}
              />
            ) : (
              <div
                role="alert"
                className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-sm"
              >
                <p className="whitespace-pre-wrap break-words">{refusal.message}</p>
                {refusal.message === NO_CHECKOUT && (
                  <p>
                    Its folder was not found on this computer. If it was moved or renamed, put it back where it was,
                    then retry.
                  </p>
                )}
              </div>
            ))}
        </div>
        <DialogFooter>
          <Button type="button" disabled={resume.isPending} onClick={submit}>
            Retry
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
