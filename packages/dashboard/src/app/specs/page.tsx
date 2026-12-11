import { SpecBoardView, SpecDrawer, CreateSpecDialog } from '@/features/specs'
import { TaskDrawer } from '@/features/tasks/components'

export default function SpecsPage() {
  return (
    <>
      <div className="flex flex-col flex-1 animate-in fade-in duration-300">
        <SpecBoardView />
      </div>
      <CreateSpecDialog />
      <SpecDrawer />
      {/* A Result card opens its linked task here, without leaving Specs. */}
      <TaskDrawer />
    </>
  )
}
