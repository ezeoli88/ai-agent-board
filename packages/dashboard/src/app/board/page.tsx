'use client'

import { BoardView } from '@/features/board'
import { TaskDrawer } from '@/features/tasks/components'

// CreateTaskDialog is mounted once, globally, in Providers. Mounting it here too
// rendered two dialogs on /board, both driven by the same store flag.
export default function BoardPage() {
  return (
    <>
      <div className="flex flex-col flex-1 animate-in fade-in duration-300">
        <BoardView />
      </div>
      <TaskDrawer />
    </>
  )
}
