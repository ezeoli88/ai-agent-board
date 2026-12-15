'use client'

import { create } from 'zustand'
import { createJSONStorage, persist, type StateStorage } from 'zustand/middleware'
import type { Repository } from '../types'

/**
 * Repo store state interface
 */
interface RepoState {
  // Selected repository
  selectedRepoId: string | null
  selectedRepo: Repository | null

  // UI state
  isAddDialogOpen: boolean
  isConfigDialogOpen: boolean
  configRepoId: string | null

  // Actions
  setSelectedRepo: (repo: Repository | null) => void
  setSelectedRepoId: (id: string | null) => void
  /** New data from the server for the selected repo. Not a choice: see `selectionStorage`. */
  refreshSelectedRepo: (repo: Repository) => void
  openAddDialog: () => void
  closeAddDialog: () => void
  openConfigDialog: (repoId: string) => void
  closeConfigDialog: () => void
}

type SavedSelection = Pick<RepoState, 'selectedRepoId'>

/** What the last action did to the selection, until it is saved. */
let unsavedChange: 'choice' | 'drop' | null = null

/**
 * The selected id is saved twice: in sessionStorage, the repo of this tab, so a
 * reload never changes it; and in localStorage, the last one chosen in any tab,
 * where a new tab starts.
 *
 * `persist` saves after every change of the store, also when a dialog opens or
 * the repo's data is refreshed. Only a change of the selection is saved here:
 * otherwise this tab would undo the choice made later in another tab.
 */
const selectionStorage: StateStorage = {
  getItem: (name) => {
    const ownRepo = sessionStorage.getItem(name)
    if (ownRepo !== null) return ownRepo
    // A new tab: what it starts from is its own repo from now on
    const lastChoice = localStorage.getItem(name)
    if (lastChoice !== null) sessionStorage.setItem(name, lastChoice)
    return lastChoice
  },
  setItem: (name, value) => {
    const change = unsavedChange
    unsavedChange = null
    if (change === null) return

    const previous = sessionStorage.getItem(name)
    sessionStorage.setItem(name, value)
    if (change === 'choice') {
      localStorage.setItem(name, value)
    } else if (localStorage.getItem(name) === previous) {
      // Only the dropped repo: another tab can have chosen another one since
      localStorage.removeItem(name)
    }
  },
  removeItem: (name) => {
    sessionStorage.removeItem(name)
    localStorage.removeItem(name)
  },
}

/**
 * The selected repo. Only its id is saved (see `selectionStorage`); the repo
 * itself is loaded from the server (see `useRepoContext`).
 */
export const useRepoStore = create<RepoState>()(
  persist(
    (set) => {
      const select = (selection: Pick<RepoState, 'selectedRepoId' | 'selectedRepo'>) => {
        unsavedChange = selection.selectedRepoId === null ? 'drop' : 'choice'
        set(selection)
      }

      return {
        // Initial state
        selectedRepoId: null,
        selectedRepo: null,
        isAddDialogOpen: false,
        isConfigDialogOpen: false,
        configRepoId: null,

        // Actions
        setSelectedRepo: (repo) => select({
          selectedRepo: repo,
          selectedRepoId: repo?.id ?? null,
        }),

        setSelectedRepoId: (id) => select({
          selectedRepoId: id,
          selectedRepo: null, // Loaded by useRepoContext
        }),

        refreshSelectedRepo: (repo) => set((state) => (
          state.selectedRepoId === repo.id ? { selectedRepo: repo } : state
        )),

        openAddDialog: () => set({ isAddDialogOpen: true }),

        closeAddDialog: () => set({ isAddDialogOpen: false }),

        openConfigDialog: (repoId) => set({
          isConfigDialogOpen: true,
          configRepoId: repoId,
        }),

        closeConfigDialog: () => set({
          isConfigDialogOpen: false,
          configRepoId: null,
        }),
      }
    },
    {
      name: 'dash-agent-repo',
      storage: createJSONStorage<SavedSelection>(() => selectionStorage),
      partialize: (state) => ({ selectedRepoId: state.selectedRepoId }),
    },
  ),
)
