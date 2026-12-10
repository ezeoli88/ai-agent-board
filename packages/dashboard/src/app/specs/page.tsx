import { SpecBoardView, SpecDrawer, CreateSpecDialog } from '@/features/specs'

export default function SpecsPage() {
  return (
    <>
      <div className="flex flex-col flex-1 animate-in fade-in duration-300">
        <SpecBoardView />
      </div>
      <CreateSpecDialog />
      <SpecDrawer />
    </>
  )
}
