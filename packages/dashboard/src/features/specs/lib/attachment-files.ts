import { ALLOWED_ATTACHMENT_EXTENSIONS, MAX_ATTACHMENT_BYTES } from '../types'

export interface RejectedAttachment {
  file: File
  /** User-facing reason, starting with the file name. */
  message: string
}

export interface AttachmentCheck {
  accepted: File[]
  rejected: RejectedAttachment[]
}

function extensionOf(filename: string): string {
  const dot = filename.lastIndexOf('.')
  return dot === -1 ? '' : filename.slice(dot).toLowerCase()
}

/**
 * Client-side checks for spec attachments (type and size), run before any
 * upload. The server applies the same rules; checking here gives the user a
 * message per file instead of a failed request for the whole batch.
 */
export function checkAttachmentFiles(files: readonly File[]): AttachmentCheck {
  const accepted: File[] = []
  const rejected: RejectedAttachment[] = []
  for (const file of files) {
    if (!(ALLOWED_ATTACHMENT_EXTENSIONS as readonly string[]).includes(extensionOf(file.name))) {
      rejected.push({
        file,
        message: `${file.name}: file type not allowed (${ALLOWED_ATTACHMENT_EXTENSIONS.join(', ')})`,
      })
    } else if (file.size > MAX_ATTACHMENT_BYTES) {
      rejected.push({
        file,
        message: `${file.name}: larger than ${MAX_ATTACHMENT_BYTES / (1024 * 1024)} MB`,
      })
    } else {
      accepted.push(file)
    }
  }
  return { accepted, rejected }
}

export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

/** Value for a file input's `accept` attribute. */
export const ATTACHMENT_ACCEPT = ALLOWED_ATTACHMENT_EXTENSIONS.join(',')
