'use client'

import { useRef, useState, type ChangeEvent, type ReactNode } from 'react'
import { Loader2, Paperclip, X } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import {
  useSpecAttachments,
  useUploadSpecAttachments,
  useDeleteSpecAttachment,
  useIsUploadingSpecAttachments,
} from '../../hooks/use-spec-attachments'
import { ATTACHMENT_ACCEPT, checkAttachmentFiles, formatFileSize } from '../../lib/attachment-files'
import { isBriefReady } from '../../lib/stage'
import type { Spec } from '../../types'

interface InputWithAttachmentsProps {
  spec: Spec
  /** True from the request that starts a run until the run starts: it would not get a file added now. */
  isStarting?: boolean
  /** The text field and its Send button. */
  children: ReactNode
}

/**
 * A chat input with the spec's reference files: the attached ones above it and
 * a button to add more next to it. Files upload as soon as they are picked;
 * invalid ones are rejected here, before any upload.
 */
export function InputWithAttachments({ spec, isStarting = false, children }: InputWithAttachmentsProps) {
  const pickerRef = useRef<HTMLInputElement>(null)
  const { data: attachments = [] } = useSpecAttachments(spec.id)
  const upload = useUploadSpecAttachments()
  const isUploading = useIsUploadingSpecAttachments(spec.id)
  const remove = useDeleteSpecAttachment()

  const isRunning = spec.status === 'generating'
  const isLocked = isRunning || isStarting

  // Uploading starts no run, so the user is told that the agent has not read the
  // files. A run reads the ones that were there when it started, not the ones
  // whose upload ended later.
  const [unreadIds, setUnreadIds] = useState<string[]>([])
  const [wasRunning, setWasRunning] = useState(isRunning)
  if (isRunning !== wasRunning) {
    setWasRunning(isRunning)
    if (isRunning) setUnreadIds([])
  }
  const hasUnread = !isRunning && attachments.some((a) => unreadIds.includes(a.id))

  const handlePicked = (e: ChangeEvent<HTMLInputElement>) => {
    const picked = Array.from(e.target.files ?? [])
    e.target.value = '' // lets the user pick the same file again
    const { accepted, rejected } = checkAttachmentFiles(picked)
    for (const { message } of rejected) toast.error(message)
    if (accepted.length === 0) return
    upload.mutate(
      { id: spec.id, files: accepted },
      {
        onSuccess: (added) => setUnreadIds((ids) => [...ids, ...added.map((a) => a.id)]),
        onError: (err) => toast.error(err.message),
      },
    )
  }

  return (
    <>
      {attachments.length > 0 && (
        // Many files scroll here instead of pushing the chat away.
        <ul aria-label="Attached files" className="flex max-h-20 flex-wrap gap-1.5 overflow-y-auto">
          {attachments.map((a) => (
            <li
              key={a.id}
              className="flex max-w-full min-w-0 items-center gap-1.5 rounded-md border bg-muted/50 py-0.5 pr-0.5 pl-2 text-xs"
            >
              <span className="max-w-40 truncate" title={a.filename}>
                {a.filename}
              </span>
              <span className="shrink-0 text-muted-foreground">{formatFileSize(a.size_bytes)}</span>
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={`Remove ${a.filename}`}
                disabled={isLocked || remove.isPending}
                onClick={() =>
                  remove.mutate(
                    { id: spec.id, attachmentId: a.id },
                    { onError: (err) => toast.error(err.message) },
                  )
                }
              >
                <X aria-hidden="true" />
              </Button>
            </li>
          ))}
        </ul>
      )}
      {/* Always mounted: a screen reader announces a change of text, not a new element. */}
      <p role="status" className="text-xs text-muted-foreground empty:sr-only">
        {isUploading ? 'Uploading…' : hasUnread && unreadText(spec)}
      </p>
      <div className="flex gap-2">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label="Add files"
          title="Add files"
          className="shrink-0 self-end"
          disabled={isLocked || isUploading}
          onClick={() => pickerRef.current?.click()}
        >
          {isUploading ? (
            <Loader2 className="animate-spin" aria-hidden="true" />
          ) : (
            <Paperclip aria-hidden="true" />
          )}
        </Button>
        <input
          ref={pickerRef}
          type="file"
          multiple
          hidden
          accept={ATTACHMENT_ACCEPT}
          disabled={isLocked || isUploading}
          onChange={handlePicked}
        />
        {children}
      </div>
    </>
  )
}

/** The run that a confirmed brief starts writes the spec, and it gets no files. */
function unreadText(spec: Spec): string {
  const text = 'The agent has not read the new files yet. Send a message so it reads them'
  return isBriefReady(spec) ? `${text} before you confirm the brief.` : `${text}.`
}
