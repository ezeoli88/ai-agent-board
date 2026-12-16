import { cn } from '@/lib/utils'

interface UnsavedEditReasonProps {
  /** For the `aria-describedby` of the control that is blocked. */
  id: string
  /** What the user is editing. */
  document: 'brief' | 'spec'
  className?: string
}

/** Why a control that would throw away an unsaved edit is blocked. Goes next to that control. */
export function UnsavedEditReason({ id, document, className }: UnsavedEditReasonProps) {
  return (
    <p id={id} className={cn('text-xs text-muted-foreground', className)}>
      Save or cancel your edit of the {document} first.
    </p>
  )
}
