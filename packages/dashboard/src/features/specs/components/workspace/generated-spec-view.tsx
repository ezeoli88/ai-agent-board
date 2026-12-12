'use client'

import { useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { useUpdateSpec } from '../../hooks/use-spec-mutations'
import type { Spec } from '../../types'

interface GeneratedSpecViewProps {
  spec: Spec
  /** Allows editing the spec text (not while an agent run is in progress). */
  editable: boolean
}

/** The generated spec document, rendered as Markdown with an optional editor. */
export function GeneratedSpecView({ spec, editable }: GeneratedSpecViewProps) {
  const text = spec.final_spec ?? spec.draft_spec ?? ''
  // Keyed on the text so a regenerated spec resets the editor
  return <SpecText key={text} spec={spec} text={text} editable={editable} />
}

function SpecText({ spec, text, editable }: { spec: Spec; text: string; editable: boolean }) {
  const [editing, setEditing] = useState(false)
  const [value, setValue] = useState(text)
  const update = useUpdateSpec()

  const canSave = value.trim().length > 0 && value !== text && !update.isPending

  const save = () => {
    update.mutate(
      { id: spec.id, input: { final_spec: value } },
      {
        onSuccess: () => {
          toast.success('Spec saved. Check gaps again before you start coding.')
          setEditing(false)
        },
        onError: (err) => toast.error(err.message),
      },
    )
  }

  const cancel = () => {
    setValue(text)
    setEditing(false)
  }

  if (editing) {
    return (
      <div className="space-y-2">
        <Textarea
          value={value}
          onChange={(e) => setValue(e.target.value)}
          aria-label="Spec text"
          rows={16}
          className="font-mono text-sm"
        />
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" onClick={cancel}>
            Cancel
          </Button>
          <Button type="button" size="sm" disabled={!canSave} onClick={save}>
            Save
          </Button>
        </div>
      </div>
    )
  }

  return (
    <div className="space-y-2">
      {editable && (
        <div className="flex justify-end">
          <Button type="button" variant="outline" size="sm" onClick={() => setEditing(true)}>
            Edit
          </Button>
        </div>
      )}
      {text.trim() ? <Markdown content={text} /> : <p className="text-sm text-muted-foreground">No spec yet.</p>}
    </div>
  )
}
