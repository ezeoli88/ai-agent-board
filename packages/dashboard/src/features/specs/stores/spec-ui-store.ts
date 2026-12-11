'use client'

import { create } from 'zustand'

/**
 * Ephemeral spec UI state. Nothing is persisted: the open spec lives in the
 * URL (/specs/$specId). A `dash-agent-spec-ui` key left in localStorage by
 * older versions is never read.
 */
interface SpecUIState {
  isCreateModalOpen: boolean
  openCreateModal: () => void
  closeCreateModal: () => void
}

export const useSpecUIStore = create<SpecUIState>()((set) => ({
  isCreateModalOpen: false,
  openCreateModal: () => set({ isCreateModalOpen: true }),
  closeCreateModal: () => set({ isCreateModalOpen: false }),
}))
