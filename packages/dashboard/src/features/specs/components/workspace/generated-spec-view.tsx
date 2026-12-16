'use client'

import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { useUpdateSpec } from '../../hooks/use-spec-mutations'
import type { TextEdit } from '../../hooks/use-text-edit'
import { specText } from '../../lib/spec-text'
import type { Spec } from '../../types'

interface GeneratedSpecViewProps {
  spec: Spec
  /** The user's edit of the spec text. Without it the spec is read-only. */
  edit?: TextEdit
  /** True while the edit cannot take any text: the editor is about to go away. */
  isLocked?: boolean
}

/** The generated spec document, rendered as Markdown with an optional editor. */
export function GeneratedSpecView({ spec, edit, isLocked = false }: GeneratedSpecViewProps) {
  // Here and not in the editor: the saved text closes it before the save has ended.
  const update = useUpdateSpec()

  const save = (text: string) => {
    update.mutate(
      { id: spec.id, input: { final_spec: text } },
      {
        onSuccess: () => {
          toast.success('Spec saved. Check gaps again before you start coding.')
          edit?.close()
        },
        onError: (err) => toast.error(err.message),
      },
    )
  }

  if (edit?.isOpen) {
    return (
      <SpecEditor
        edit={edit}
        isReadOnly={isLocked || update.isPending}
        // The server refuses a new text while an agent run is in progress.
        canSave={spec.status !== 'generating' && !update.isPending}
        onSave={() => save(edit.draft)}
      />
    )
  }

  const text = specText(spec)
  return (
    <div className="space-y-2">
      {edit && spec.status !== 'generating' && (
        <div className="flex justify-end">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={isLocked || update.isPending}
            onClick={edit.open}
          >
            Edit
          </Button>
        </div>
      )}
      {text.trim() ? <Markdown content={text} /> : <p className="text-sm text-muted-foreground">No spec yet.</p>}
    </div>
  )
}

interface SpecEditorProps {
  edit: TextEdit
  isReadOnly: boolean
  canSave: boolean
  onSave: () => void
}

function SpecEditor({ edit, isReadOnly, canSave, onSave }: SpecEditorProps) {
  return (
    <div className="space-y-2">
      <Textarea
        value={edit.draft}
        onChange={(e) => edit.change(e.target.value)}
        readOnly={isReadOnly}
        aria-label="Spec text"
        rows={16}
        className="font-mono text-sm"
      />
      {/* Always mounted: a screen reader announces a change of text, not a new element. */}
      <p role="status" className="text-xs text-amber-700 empty:sr-only dark:text-amber-400">
        {edit.isOutdated && 'The spec changed since you started editing. Saving your edit replaces the new version.'}
      </p>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={edit.close}>
          Cancel
        </Button>
        <Button
          type="button"
          size="sm"
          disabled={!canSave || !edit.hasUnsavedChanges || !edit.draft.trim()}
          onClick={onSave}
        >
          Save
        </Button>
      </div>
    </div>
  )
}
