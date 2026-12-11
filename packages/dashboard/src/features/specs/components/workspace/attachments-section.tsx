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
import { MAX_ATTACHMENT_BYTES, ALLOWED_ATTACHMENT_EXTENSIONS } from '../../types'

interface AttachmentsSectionProps {
  specId: string
  disabled?: boolean
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function extensionOf(filename: string): string {
  const dot = filename.lastIndexOf('.')
  return dot === -1 ? '' : filename.slice(dot).toLowerCase()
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
    const valid: File[] = []
    for (const file of picked) {
      if (!(ALLOWED_ATTACHMENT_EXTENSIONS as readonly string[]).includes(extensionOf(file.name))) {
        toast.error(`${file.name}: file type not allowed (${ALLOWED_ATTACHMENT_EXTENSIONS.join(', ')})`)
      } else if (file.size > MAX_ATTACHMENT_BYTES) {
        toast.error(`${file.name}: larger than ${MAX_ATTACHMENT_BYTES / (1024 * 1024)} MB`)
      } else {
        valid.push(file)
      }
    }
    if (valid.length === 0) return
    upload.mutate(
      { id: specId, files: valid },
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
              <span className="text-xs text-muted-foreground">{formatSize(a.size_bytes)}</span>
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
          accept={ALLOWED_ATTACHMENT_EXTENSIONS.join(',')}
          disabled={disabled || upload.isPending}
          onChange={handleChange}
        />
      </div>
    </section>
  )
}
