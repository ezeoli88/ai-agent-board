import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { act } from 'react'
import { renderWithProviders, screen } from '@/test/test-utils'
import { createMockChainTask, createMockTask, resetTaskCounter } from '@/test/fixtures'
import { BoardView } from '../board-view'
import type { DragStartEvent, DragEndEvent } from '@dnd-kit/core'

/**
 * The drag handler must ignore spec chain cards (the server starts them).
 *
 * Strategy: Mock @dnd-kit/core to capture the onDragStart and onDragEnd
 * callbacks passed to DndContext, then invoke them directly with test data
 * to verify the real handleDragEnd logic triggers startTask.mutate.
 */

// ---------------------------------------------------------------------------
// Capture callbacks from DndContext
// ---------------------------------------------------------------------------

let capturedOnDragStart: ((event: DragStartEvent) => void) | undefined
let capturedOnDragEnd: ((event: DragEndEvent) => void) | undefined

vi.mock('@dnd-kit/core', () => ({
  DndContext: ({ onDragStart, onDragEnd, children }: {
    onDragStart?: (event: DragStartEvent) => void
    onDragEnd?: (event: DragEndEvent) => void
    children: React.ReactNode
    sensors?: unknown
  }) => {
    capturedOnDragStart = onDragStart
    capturedOnDragEnd = onDragEnd
    return <div data-testid="dnd-context">{children}</div>
  },
  DragOverlay: ({ children }: { children: React.ReactNode }) => (
    <div data-testid="drag-overlay">{children}</div>
  ),
  PointerSensor: vi.fn(),
  useSensor: vi.fn(() => ({})),
  useSensors: vi.fn(() => []),
}))

// ---------------------------------------------------------------------------
// Mock hooks
// ---------------------------------------------------------------------------

const mockStartMutate = vi.fn()
vi.mock('@/features/tasks/hooks/use-start-task', () => ({
  useStartTask: () => ({
    mutate: mockStartMutate,
    mutateAsync: vi.fn(),
    isPending: false,
    isError: false,
    error: null,
    isSuccess: false,
    reset: vi.fn(),
  }),
}))

const draftTask = createMockChainTask({ id: 'chain-draft', status: 'draft', title: 'Chain Draft' })
const codingTask = createMockTask({ id: 'coding-1', status: 'coding', title: 'Coding Task' })
void codingTask

vi.mock('../../hooks/use-board-tasks', () => ({
  useBoardTasks: () => ({
    columns: {
      todo: [draftTask],
      inProgress: [codingTask],
      inReview: [],
      done: [],
      failed: [],
      canceled: [],
    },
    isLoading: false,
    isError: false,
    error: null,
    totalTasks: 2,
    getColumnCount: (id: string) => {
      const counts: Record<string, number> = { todo: 1, inProgress: 1 }
      return counts[id] ?? 0
    },
  }),
}))

vi.mock('../board-header', () => ({
  BoardHeader: () => <div data-testid="board-header">Header</div>,
}))

vi.mock('../board-column', () => ({
  BoardColumn: ({ config, tasks }: { config: { id: string; title: string }; tasks: unknown[] }) => (
    <div data-testid={`column-${config.id}`}>{config.title} ({tasks.length})</div>
  ),
  BoardColumnSkeleton: () => <div data-testid="column-skeleton">Skeleton</div>,
}))

vi.mock('../board-card', () => ({
  BoardCard: ({ task }: { task: { id: string; title: string } }) => (
    <div data-testid={`card-${task.id}`}>{task.title}</div>
  ),
}))

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}))

vi.mock('@/features/tasks/hooks/query-keys', () => ({
  taskKeys: { all: ['tasks'], lists: () => ['tasks', 'list'], detail: (id: string) => ['tasks', id] },
}))

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('BoardView drag handler and spec chain cards', () => {
  beforeEach(() => {
    resetTaskCounter()
  })
  afterEach(() => {
    vi.clearAllMocks()
  })

  it('does NOT start a draft spec task dropped on inProgress', () => {
    renderWithProviders(<BoardView />)
    const active = { id: 'chain-draft', data: { current: { task: draftTask } }, rect: { current: { initial: null, translated: null } } }

    act(() => {
      capturedOnDragStart!({ active } as unknown as DragStartEvent)
    })
    act(() => {
      capturedOnDragEnd!({
        active,
        over: { id: 'inProgress', data: { current: undefined }, disabled: false, rect: null },
        collisions: null,
        delta: { x: 0, y: 0 },
        activatorEvent: null,
      } as unknown as DragEndEvent)
    })

    expect(mockStartMutate).not.toHaveBeenCalled()
  })
})
