'use client'

import { useRef } from 'react'
import { Paperclip, X } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import {
  useSpecAttachments,
  useUploadSpecAttachments,
  useDeleteSpecAttachment,
} from '../../hooks/use-spec-attachments'
import { ATTACHMENT_ACCEPT, checkAttachmentFiles, formatFileSize } from '../../lib/attachment-files'

interface AttachmentsSectionProps {
  specId: string
  disabled?: boolean
}

/** Reference files for the agent. Invalid files are rejected here, before any upload. */
export function AttachmentsSection({ specId, disabled = false }: AttachmentsSectionProps) {
  const inputRef = useRef<HTMLInputElement>(null)
  const { data: attachments = [] } = useSpecAttachments(specId)
  const upload = useUploadSpecAttachments()
  const remove = useDeleteSpecAttachment()

  const handleChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const picked = Array.from(e.target.files ?? [])
    e.target.value = '' // permite volver a elegir el mismo archivo
    const { accepted, rejected } = checkAttachmentFiles(picked)
    for (const { message } of rejected) toast.error(message)
    if (accepted.length === 0) return
    upload.mutate(
      { id: specId, files: accepted },
      { onError: (err) => toast.error(err.message) },
    )
  }

  return (
    <section aria-labelledby="attachments-heading" className="space-y-2">
      <h3 id="attachments-heading" className="text-sm font-medium">
        Attachments
      </h3>
      {attachments.length > 0 && (
        <ul className="space-y-1">
          {attachments.map((a) => (
            <li key={a.id} className="flex items-center gap-2 text-sm">
              <Paperclip className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="min-w-0 flex-1 truncate" title={a.filename}>
                {a.filename}
              </span>
              <span className="text-xs text-muted-foreground">{formatFileSize(a.size_bytes)}</span>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="h-6 w-6"
                aria-label={`Remove ${a.filename}`}
                disabled={disabled || remove.isPending}
                onClick={() =>
                  remove.mutate(
                    { id: specId, attachmentId: a.id },
                    { onError: (err) => toast.error(err.message) },
                  )
                }
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </li>
          ))}
        </ul>
      )}
      <div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={disabled || upload.isPending}
          onClick={() => inputRef.current?.click()}
        >
          {upload.isPending ? 'Uploading…' : 'Add files'}
        </Button>
        <input
          ref={inputRef}
          type="file"
          multiple
          className="sr-only"
          aria-label="Add files"
          tabIndex={-1}
          accept={ATTACHMENT_ACCEPT}
          disabled={disabled || upload.isPending}
          onChange={handleChange}
        />
      </div>
    </section>
  )
}
