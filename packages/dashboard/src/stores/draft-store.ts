'use client'

import { create } from 'zustand'
import { createJSONStorage, persist, type StateStorage } from 'zustand/middleware'

/** What the text is for, and the repo, spec or task that it belongs to. */
export type DraftKey = `${'new-spec' | 'spec-refine' | 'spec-adjust' | 'task-chat'}:${string}`

/** A picked file. Without `file`, it was picked before the page was reloaded and has to be picked again. */
export interface DraftFile {
  name: string
  file?: File
}

interface DraftState {
  texts: Record<string, string>
  files: Record<string, DraftFile[]>
  setText: (key: DraftKey, text: string) => void
  setFiles: (key: DraftKey, files: DraftFile[]) => void
  /** Takes out the text that was sent. What was typed after it stays, and so does a text that is another one. */
  removeSent: (key: DraftKey, sent: string) => void
  /** Throws away the text and the files. */
  discard: (key: DraftKey) => void
}

/** `sessionStorage`, or nothing where the browser refuses it (full, blocked): the drafts then last until a reload. */
const tabStorage: StateStorage = {
  getItem: (name) => {
    try {
      return sessionStorage.getItem(name)
    } catch {
      return null
    }
  },
  setItem: (name, value) => {
    try {
      sessionStorage.setItem(name, value)
    } catch {
      // Typing has to go on working. The store still has the draft.
    }
  },
  removeItem: (name) => {
    try {
      sessionStorage.removeItem(name)
    } catch {
      // Same
    }
  },
}

/** `record` with the entry of `key`, or without it when the value is empty. */
function withEntry<T extends { length: number }>(record: Record<string, T>, key: string, value: T): Record<string, T> {
  const { [key]: _previous, ...rest } = record
  return value.length > 0 ? { ...rest, [key]: value } : rest
}

/**
 * What the user wrote and has not sent. It is here, and not in the component
 * where it is written, so it survives leaving the page. It is saved in
 * `sessionStorage`: it also survives a reload, and each browser tab has its own.
 */
export const useDraftStore = create<DraftState>()(
  persist(
    (set) => ({
      texts: {},
      files: {},
      setText: (key, text) => set((state) => ({ texts: withEntry(state.texts, key, text) })),
      setFiles: (key, files) => set((state) => ({ files: withEntry(state.files, key, files) })),
      removeSent: (key, sent) =>
        set((state) => {
          const text = state.texts[key]
          if (!text?.startsWith(sent)) return state
          return { texts: withEntry(state.texts, key, text.slice(sent.length).trimStart()) }
        }),
      discard: (key) =>
        set((state) => ({ texts: withEntry(state.texts, key, ''), files: withEntry(state.files, key, []) })),
    }),
    {
      name: 'dash-agent-drafts',
      storage: createJSONStorage(() => tabStorage),
      partialize: ({ texts, files }) => ({
        texts,
        // A `File` cannot be saved
        files: Object.fromEntries(Object.entries(files).map(([key, list]) => [key, list.map(({ name }) => ({ name }))])),
      }),
    },
  ),
)

/** The unsent text of an input. */
export function useDraftText(key: DraftKey) {
  const text = useDraftStore((state) => state.texts[key] ?? '')
  const setText = useDraftStore((state) => state.setText)
  const removeSent = useDraftStore((state) => state.removeSent)

  return {
    text,
    change: (next: string) => setText(key, next),
    /** See `DraftState.removeSent`. Works after the component is gone, as the answer to a request can arrive then. */
    removeSent: (sent: string) => removeSent(key, sent),
  }
}
