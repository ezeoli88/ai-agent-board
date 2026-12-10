'use client'

import { BoardView } from '@/features/board'
import { CreateTaskDialog, TaskDrawer } from '@/features/tasks/components'

export default function BoardPage() {
  return (
    <>
      <div className="flex flex-col flex-1 animate-in fade-in duration-300">
        <BoardView />
      </div>
      <CreateTaskDialog />
      <TaskDrawer />
    </>
  )
}
