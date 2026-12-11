import { SpecDetail } from '@/features/specs/components/spec-detail'

export default function SpecDetailPage() {
  return (
    // A comfortable reading width for long specs.
    <div className="mx-auto w-full max-w-4xl animate-in fade-in duration-300">
      <SpecDetail />
    </div>
  )
}
