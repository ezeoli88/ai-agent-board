'use client'

import { Loader2, MonitorUp } from 'lucide-react'
import { Button } from '@/components/ui/button'

interface OpenEditorButtonProps {
  onClick: () => void
  isPending: boolean
  /** Blocked by something else, such as another action of the same card. */
  disabled?: boolean
}

/** "Open in VS Code", for the tasks `canOpenInEditor` accepts. Pair it with `useOpenEditor`. */
export function OpenEditorButton({ onClick, isPending, disabled = false }: OpenEditorButtonProps) {
  return (
    <Button type="button" variant="outline" size="sm" disabled={disabled || isPending} onClick={onClick}>
      {isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : <MonitorUp className="h-4 w-4" />}
      {isPending ? 'Opening VS Code...' : 'Open in VS Code'}
    </Button>
  )
}
