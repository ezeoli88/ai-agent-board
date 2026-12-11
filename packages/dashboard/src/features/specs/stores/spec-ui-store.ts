'use client'

import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import type { SpecStatus } from '../types'

interface SpecUIState {
  // Filter state
  statusFilter: SpecStatus[]
  setStatusFilter: (statuses: SpecStatus[]) => void

  // Create modal state (ephemeral, not persisted)
  isCreateModalOpen: boolean
  openCreateModal: () => void
  closeCreateModal: () => void
}

// Only persist filter preferences. The open spec lives in the URL
// (/specs/$specId), not here.
interface PersistedState {
  statusFilter: SpecStatus[]
}

export const useSpecUIStore = create<SpecUIState>()(
  persist(
    (set) => ({
      // Filter state
      statusFilter: [],
      setStatusFilter: (statuses) => set({ statusFilter: statuses }),

      // Create modal state
      isCreateModalOpen: false,
      openCreateModal: () => set({ isCreateModalOpen: true }),
      closeCreateModal: () => set({ isCreateModalOpen: false }),
    }),
    {
      name: 'dash-agent-spec-ui',
      partialize: (state): PersistedState => ({
        statusFilter: state.statusFilter,
      }),
    }
  )
)
