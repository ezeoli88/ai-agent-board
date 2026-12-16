'use client'

import { useState } from 'react'

/** An edit of a stored text, e.g. the brief or the spec. */
export interface TextEdit {
  isOpen: boolean
  /** The text in the editor. */
  draft: string
  /** True when closing the edit would lose text: it differs from the stored one. */
  hasUnsavedChanges: boolean
  /** True when the stored text changed after the edit was opened, so saving replaces it. */
  isOutdated: boolean
  /** The stored text on screen: the one the open edit started from, otherwise the latest. */
  baseText: string
  open: () => void
  change: (draft: string) => void
  close: () => void
}

/**
 * Holds the edit above the editor, in the stage, because what would throw it away
 * is in both panes: they read `hasUnsavedChanges` and block it.
 *
 * When the stored text changes anyway (an agent run, another tab, MCP), an edit
 * without unsaved changes closes, and one with them stays open and `isOutdated`.
 */
export function useTextEdit(storedText: string): TextEdit {
  const [edit, setEdit] = useState<{ baseText: string; draft: string } | null>(null)
  const [lastStoredText, setLastStoredText] = useState(storedText)

  if (storedText !== lastStoredText) {
    setLastStoredText(storedText)
    if (edit && (edit.draft === lastStoredText || edit.draft === storedText)) setEdit(null)
  }

  return {
    isOpen: edit !== null,
    draft: edit?.draft ?? '',
    hasUnsavedChanges: edit !== null && edit.draft !== storedText,
    isOutdated: edit !== null && edit.baseText !== storedText,
    baseText: edit?.baseText ?? storedText,
    open: () => setEdit({ baseText: storedText, draft: storedText }),
    change: (draft) => setEdit((current) => current && { ...current, draft }),
    close: () => setEdit(null),
  }
}
