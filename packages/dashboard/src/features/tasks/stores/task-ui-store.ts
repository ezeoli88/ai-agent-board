'use client'

import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import type { AgentEffort } from '@dash-agent/shared'
import type { TaskStatus, LogEntry } from '../types'

/** The model and effort last used with one agent (effort null = "Default"). */
export interface AgentChoice {
  model: string | null
  effort: AgentEffort | null
}

/**
 * Moves the task drawer by changing the URL (see `useTaskDrawerUrl`). Registered
 * only while the board is mounted; null closes the drawer.
 */
export type DrawerNavigator = (taskId: string | null) => void

let drawerNavigator: DrawerNavigator | null = null

/**
 * Makes `openDrawer` and `closeDrawer` go through the URL instead of setting the
 * state, so the URL stays the one source of truth for the drawer on the board.
 */
export function setDrawerNavigator(navigator: DrawerNavigator | null) {
  drawerNavigator = navigator
}

export type DrawerTab = 'chat' | 'commits' | 'review'

interface TaskUIState {
  // Filter state
  statusFilter: TaskStatus[];
  searchQuery: string;
  setStatusFilter: (statuses: TaskStatus[]) => void;
  setSearchQuery: (query: string) => void;
  clearFilters: () => void;

  // Create modal state
  isCreateModalOpen: boolean;
  openCreateModal: () => void;
  closeCreateModal: () => void;

  // Auto-scroll state for logs
  isAutoScrollEnabled: boolean;
  toggleAutoScroll: () => void;

  // Selected task for detail view
  selectedTaskId: string | null;
  setSelectedTaskId: (taskId: string | null) => void;

  // Task logs state - persisted across tab switches
  taskLogs: Record<string, LogEntry[]>;
  addTaskLog: (taskId: string, log: LogEntry) => void;
  addTaskLogs: (taskId: string, logs: LogEntry[]) => void;
  setTaskLogs: (taskId: string, logs: LogEntry[]) => void;
  clearTaskLogs: (taskId: string) => void;
  getTaskLogs: (taskId: string) => LogEntry[];

  // Unread PR comments state - persisted to localStorage
  // Map of taskId to Set of unread comment IDs
  unreadComments: Record<string, number[]>;
  addUnreadComment: (taskId: string, commentId: number) => void;
  markCommentAsRead: (taskId: string, commentId: number) => void;
  markAllCommentsAsRead: (taskId: string) => void;
  getUnreadCount: (taskId: string) => number;
  hasUnreadComments: (taskId: string) => boolean;

  // Drawer state (ephemeral, not persisted)
  drawerTaskId: string | null;
  drawerInitialTab: DrawerTab | null;
  openDrawer: (taskId: string) => void;
  openDrawerWithTab: (taskId: string, tab: DrawerTab) => void;
  clearDrawerTabIntent: () => void;
  closeDrawer: () => void;

  // Last used agent preferences (persisted)
  lastAgentType: string | null;
  lastAgentModel: string | null;
  /** null = "Default" (provider decides the effort) */
  lastAgentEffort: AgentEffort | null;
  /**
   * The model and effort last used with each agent, by agent id. Picking an
   * agent preselects its entry; the agent's first model when there is none.
   */
  lastAgentChoices: Record<string, AgentChoice>;
  setLastAgent: (
    agentType: string | null,
    agentModel: string | null,
    agentEffort: AgentEffort | null
  ) => void;
}

// Persisted state (stored in localStorage)
interface PersistedState {
  unreadComments: Record<string, number[]>;
  lastAgentType: string | null;
  lastAgentModel: string | null;
  lastAgentEffort: AgentEffort | null;
  lastAgentChoices: Record<string, AgentChoice>;
}

/** Version 1 added `lastAgentChoices`. */
const PERSIST_VERSION = 1;

export const useTaskUIStore = create<TaskUIState>()(
  persist(
    (set, get) => ({
      // Filter state
      statusFilter: [],
      searchQuery: '',
      setStatusFilter: (statuses) => set({ statusFilter: statuses }),
      setSearchQuery: (query) => set({ searchQuery: query }),
      clearFilters: () => set({ statusFilter: [], searchQuery: '' }),

      // Create modal state
      isCreateModalOpen: false,
      openCreateModal: () => set({ isCreateModalOpen: true }),
      closeCreateModal: () => set({ isCreateModalOpen: false }),

      // Auto-scroll state
      isAutoScrollEnabled: true,
      toggleAutoScroll: () => set((state) => ({
        isAutoScrollEnabled: !state.isAutoScrollEnabled
      })),

      // Selected task
      selectedTaskId: null,
      setSelectedTaskId: (taskId) => set({ selectedTaskId: taskId }),

      // Task logs state - persisted across tab switches
      taskLogs: {},
      addTaskLog: (taskId, log) => set((state) => ({
        taskLogs: {
          ...state.taskLogs,
          [taskId]: [...(state.taskLogs[taskId] || []), log],
        },
      })),
      addTaskLogs: (taskId, logs) => set((state) => ({
        taskLogs: {
          ...state.taskLogs,
          [taskId]: [...(state.taskLogs[taskId] || []), ...logs],
        },
      })),
      setTaskLogs: (taskId, logs) => set((state) => ({
        taskLogs: {
          ...state.taskLogs,
          [taskId]: logs,
        },
      })),
      clearTaskLogs: (taskId) => set((state) => ({
        taskLogs: {
          ...state.taskLogs,
          [taskId]: [],
        },
      })),
      getTaskLogs: (taskId) => get().taskLogs[taskId] || [],

      // Drawer state (ephemeral, not persisted)
      drawerTaskId: null,
      drawerInitialTab: null,
      openDrawer: (taskId) => {
        set({ drawerInitialTab: null })
        if (drawerNavigator) drawerNavigator(taskId)
        else set({ drawerTaskId: taskId })
      },
      openDrawerWithTab: (taskId, tab) => {
        set({ drawerInitialTab: tab })
        if (drawerNavigator) drawerNavigator(taskId)
        else set({ drawerTaskId: taskId })
      },
      clearDrawerTabIntent: () => set({ drawerInitialTab: null }),
      closeDrawer: () => {
        set({ drawerInitialTab: null })
        if (drawerNavigator) drawerNavigator(null)
        else set({ drawerTaskId: null })
      },

      // Last used agent preferences (persisted)
      lastAgentType: null,
      lastAgentModel: null,
      lastAgentEffort: null,
      lastAgentChoices: {},
      setLastAgent: (agentType, agentModel, agentEffort) => set((state) => ({
        lastAgentType: agentType,
        lastAgentModel: agentModel,
        lastAgentEffort: agentEffort,
        lastAgentChoices: agentType
          ? { ...state.lastAgentChoices, [agentType]: { model: agentModel, effort: agentEffort } }
          : state.lastAgentChoices,
      })),

      // Unread comments state
      unreadComments: {},
      addUnreadComment: (taskId, commentId) => set((state) => {
        const currentUnread = state.unreadComments[taskId] || [];
        if (currentUnread.includes(commentId)) {
          return state; // Already marked as unread
        }
        return {
          unreadComments: {
            ...state.unreadComments,
            [taskId]: [...currentUnread, commentId],
          },
        };
      }),
      markCommentAsRead: (taskId, commentId) => set((state) => {
        const currentUnread = state.unreadComments[taskId] || [];
        return {
          unreadComments: {
            ...state.unreadComments,
            [taskId]: currentUnread.filter((id) => id !== commentId),
          },
        };
      }),
      markAllCommentsAsRead: (taskId) => set((state) => ({
        unreadComments: {
          ...state.unreadComments,
          [taskId]: [],
        },
      })),
      getUnreadCount: (taskId) => (get().unreadComments[taskId] || []).length,
      hasUnreadComments: (taskId) => (get().unreadComments[taskId] || []).length > 0,
    }),
    {
      name: 'dash-agent-task-ui',
      version: PERSIST_VERSION,
      // Before version 1 only the last choice was saved: it becomes the choice of its agent
      migrate: (persisted, version) => {
        const saved = (persisted ?? {}) as Partial<PersistedState>
        if (version < 1 && saved.lastAgentType && !saved.lastAgentChoices) {
          return {
            ...saved,
            lastAgentChoices: {
              [saved.lastAgentType]: {
                model: saved.lastAgentModel ?? null,
                effort: saved.lastAgentEffort ?? null,
              },
            },
          }
        }
        return saved
      },
      // Persist unreadComments and last agent preferences to localStorage
      partialize: (state): PersistedState => ({
        unreadComments: state.unreadComments,
        lastAgentType: state.lastAgentType,
        lastAgentModel: state.lastAgentModel,
        lastAgentEffort: state.lastAgentEffort,
        lastAgentChoices: state.lastAgentChoices,
      }),
    }
  )
);
