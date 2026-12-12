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
 */
export function RetryChainDialog({ specId, order, open, onOpenChange }: RetryChainDialogProps) {
  const resume = useResumeChain()
  const [note, setNote] = useState('')
  const [keepChanges, setKeepChanges] = useState(false)
  const [dirtyFiles, setDirtyFiles] = useState<string[] | null>(null)
  const noteId = useId()
  const keepId = useId()
  const label = chainTaskLabel(order)

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      setDirtyFiles(null)
      setNote('')
      setKeepChanges(false)
    }
    onOpenChange(next)
  }

  const submit = () => {
    setDirtyFiles(null)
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
          if (err instanceof ApiClientError && err.code === 'DIRTY_TREE') {
            setDirtyFiles(err.details?.files ?? [])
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
                Keep the current changes in my checkout
              </label>
            </div>
            <p id={`${keepId}-hint`} className="pl-6 text-xs text-muted-foreground">
              Without it, your checkout must be clean.
            </p>
          </div>
          {dirtyFiles && <DirtyTreeBox files={dirtyFiles} action="retry" />}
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
