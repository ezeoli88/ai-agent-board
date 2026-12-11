'use client'

import { useState, useCallback } from 'react'
import { Eye, Pencil, Save, Loader2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Card, CardContent, CardHeader } from '@/components/ui/card'
import { cn } from '@/lib/utils'
import { Markdown } from '@/components/shared/markdown'
import { useUpdateSpec } from '../hooks/use-spec-mutations'
import { toast } from 'sonner'

type EditorMode = 'edit' | 'preview'

interface SpecEditorProps {
  specId: string
  /** The content to display/edit. Falls back to final_spec, then draft_spec. */
  content: string | null
  /** Whether editing is allowed (e.g., disabled for approved/terminal specs) */
  readOnly?: boolean
}

export function SpecEditor({ specId, content, readOnly = false }: SpecEditorProps) {
  const initialMode: EditorMode = readOnly ? 'preview' : (content ? 'preview' : 'edit')
  const [mode, setMode] = useState<EditorMode>(initialMode)
  const [editedContent, setEditedContent] = useState(content ?? '')
  const updateSpec = useUpdateSpec()

  // Track whether the content has been modified from the original
  const hasChanges = editedContent !== (content ?? '')

  const handleSave = useCallback(async () => {
    if (!hasChanges) return

    try {
      await updateSpec.mutateAsync({
        id: specId,
        input: { final_spec: editedContent },
      })
      toast.success('Spec saved')
      setMode('preview')
    } catch (error) {
      console.error('Failed to save spec:', error)
      toast.error('Failed to save spec', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
    }
  }, [specId, editedContent, hasChanges, updateSpec])

  const handleToggleMode = useCallback((newMode: EditorMode) => {
    if (newMode === 'edit' && readOnly) return
    // When switching to edit, ensure we have the latest content
    if (newMode === 'edit') {
      setEditedContent(content ?? '')
    }
    setMode(newMode)
  }, [readOnly, content])

  const isEmpty = !content && !editedContent

  return (
    <Card>
      {/* Toolbar */}
      <CardHeader className="flex flex-row items-center justify-between border-b py-2 px-4">
        <div className="flex items-center gap-1">
          <Button
            variant={mode === 'edit' ? 'default' : 'ghost'}
            size="sm"
            onClick={() => handleToggleMode('edit')}
            disabled={readOnly}
            className="h-7 gap-1.5 px-2.5 text-xs"
          >
            <Pencil className="size-3.5" />
            Edit
          </Button>
          <Button
            variant={mode === 'preview' ? 'default' : 'ghost'}
            size="sm"
            onClick={() => handleToggleMode('preview')}
            className="h-7 gap-1.5 px-2.5 text-xs"
          >
            <Eye className="size-3.5" />
            Preview
          </Button>
        </div>

        {!readOnly && mode === 'edit' && (
          <Button
            size="sm"
            onClick={handleSave}
            disabled={!hasChanges || updateSpec.isPending}
            className="h-7 gap-1.5 px-3 text-xs"
          >
            {updateSpec.isPending ? (
              <Loader2 className="size-3.5 animate-spin" />
            ) : (
              <Save className="size-3.5" />
            )}
            {updateSpec.isPending ? 'Saving...' : 'Save'}
          </Button>
        )}
      </CardHeader>

      <CardContent className="p-0">
        {mode === 'edit' ? (
          <Textarea
            value={editedContent}
            onChange={(e) => setEditedContent(e.target.value)}
            placeholder="Write your spec in markdown..."
            className={cn(
              'min-h-[500px] resize-y rounded-none border-0 font-mono text-sm',
              'focus-visible:ring-0 focus-visible:ring-offset-0',
              'p-4'
            )}
          />
        ) : (
          <div className="min-h-[500px] p-4">
            {isEmpty ? (
              <div className="flex h-[460px] items-center justify-center text-muted-foreground">
                <p className="text-sm">
                  No spec content yet. {!readOnly && 'Switch to Edit mode to start writing.'}
                </p>
              </div>
            ) : (
              <Markdown content={content ?? ''} />
            )}
          </div>
        )}
      </CardContent>
    </Card>
  )
}
