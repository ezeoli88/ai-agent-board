'use client'

import { useEffect, useState, useCallback, useRef } from 'react'
import { VisuallyHidden } from 'radix-ui'
import { Link, useNavigate } from '@tanstack/react-router'
import { Maximize2 } from 'lucide-react'
import {
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetDescription,
} from '@/components/ui/sheet'
import {
  Tabs,
  TabsList,
  TabsTrigger,
  TabsContent,
} from '@/components/ui/tabs'
import { Skeleton } from '@/components/ui/skeleton'
import { Markdown } from '@/components/shared/markdown'
import { useSpec } from '../hooks/use-spec'
import { useSpecUIStore } from '../stores/spec-ui-store'
import { SpecStatusBadge } from './spec-status-badge'
import { SpecChat } from './spec-chat'
import { CancelSpecButton } from './cancel-spec-button'
import { DeleteSpecButton } from './delete-spec-button'
import { SpecActions } from './spec-actions'

/**
 * SpecDrawer - A right-side Sheet that shows a quick preview of a spec.
 * Under the header sit the spec's actions (Continue Refining, Send to Code),
 * then two tabs: "Chat" for interacting with the agent, and "Spec" for
 * viewing the draft or final spec content.
 *
 * Controlled by `specUIStore.drawerSpecId`.
 */

const MIN_WIDTH_PX = 512
const MAX_WIDTH_VW = 0.5

export function SpecDrawer() {
  const drawerSpecId = useSpecUIStore((state) => state.drawerSpecId)
  const closeDrawer = useSpecUIStore((state) => state.closeDrawer)
  const navigate = useNavigate()

  const isOpen = !!drawerSpecId
  const { data: spec, isLoading } = useSpec(drawerSpecId)

  const [activeTab, setActiveTab] = useState<string>('chat')

  // Resizable drawer width (same pattern as TaskDrawer)
  const [widthPx, setWidthPx] = useState(MIN_WIDTH_PX)
  const isDraggingRef = useRef(false)

  const handleResizeStart = useCallback((e: React.MouseEvent) => {
    e.preventDefault()
    isDraggingRef.current = true

    const onMouseMove = (ev: MouseEvent) => {
      if (!isDraggingRef.current) return
      const newWidth = window.innerWidth - ev.clientX
      const maxPx = window.innerWidth * MAX_WIDTH_VW
      setWidthPx(Math.min(Math.max(newWidth, MIN_WIDTH_PX), maxPx))
    }

    const onMouseUp = () => {
      isDraggingRef.current = false
      document.removeEventListener('mousemove', onMouseMove)
      document.removeEventListener('mouseup', onMouseUp)
    }

    document.addEventListener('mousemove', onMouseMove)
    document.addEventListener('mouseup', onMouseUp)
  }, [])

  // Close drawer when spec is deleted (spec disappears while drawer is open)
  useEffect(() => {
    if (isOpen && !isLoading && !spec) {
      closeDrawer()
    }
  }, [isOpen, isLoading, spec, closeDrawer])

  // Reset tab to "chat" when a new spec is opened
  useEffect(() => {
    if (drawerSpecId) {
      setActiveTab('chat')
    }
  }, [drawerSpecId])

  // The full page reads better than the narrow drawer for a long spec.
  const openSpecPage = (specId: string) => {
    closeDrawer()
    navigate({ to: '/specs/$specId', params: { specId } })
  }

  const openBoard = () => {
    closeDrawer()
    navigate({ to: '/board' })
  }

  const handleOpenChange = (open: boolean) => {
    if (!open) {
      closeDrawer()
    }
  }

  return (
    <Sheet open={isOpen} onOpenChange={handleOpenChange}>
      <SheetContent
        side="right"
        className="sm:!max-w-none w-full flex flex-col p-0 gap-0"
        style={{ width: widthPx }}
      >
        {/* Resize handle on the left edge */}
        <div
          onMouseDown={handleResizeStart}
          className="absolute left-0 top-0 bottom-0 w-1.5 cursor-col-resize z-50 group"
        >
          <div className="h-full w-full transition-colors bg-transparent group-hover:bg-border/60 group-active:bg-border" />
        </div>

        {isLoading || !spec ? (
          <>
            <VisuallyHidden.Root>
              <SheetTitle>Loading spec</SheetTitle>
            </VisuallyHidden.Root>
            <DrawerSkeleton />
          </>
        ) : (
          <>
            {/* Header */}
            <SheetHeader className="px-4 pt-4 pb-3 border-b space-y-2 flex-shrink-0">
              <div className="flex items-center justify-between gap-2 pr-8">
                <SpecStatusBadge status={spec.status} />
                {/* Gated on the server status, not on the SSE `isAgentRunning`
                    flag: a stuck run whose SSE stream never connects must
                    still be stoppable. */}
                {spec.status === 'generating' ? (
                  <CancelSpecButton specId={spec.id} />
                ) : (
                  <DeleteSpecButton
                    specId={spec.id}
                    onDeleted={closeDrawer}
                    className="text-muted-foreground hover:text-destructive"
                  />
                )}
              </div>
              <VisuallyHidden.Root>
                <SheetTitle>{spec.title}</SheetTitle>
                <SheetDescription>Spec details</SheetDescription>
              </VisuallyHidden.Root>
              <h2 className="text-sm font-medium leading-relaxed text-foreground line-clamp-2">
                {spec.title}
              </h2>
              {spec.user_input !== spec.title && (
                <p className="text-xs text-muted-foreground line-clamp-2">
                  {spec.user_input}
                </p>
              )}
            </SheetHeader>

            {/* Actions: shared by both tabs */}
            <SpecActions
              spec={spec}
              className="px-4 py-3 border-b flex-shrink-0"
              onRefineStarted={() => setActiveTab('chat')}
              onViewTask={openBoard}
            />

            {/* Tabs */}
            <Tabs
              value={activeTab}
              onValueChange={setActiveTab}
              className="flex flex-col flex-1 min-h-0"
            >
              <div className="border-b flex-shrink-0 px-4">
                <TabsList className="bg-transparent h-9">
                  <TabsTrigger value="chat">Chat</TabsTrigger>
                  <TabsTrigger value="spec">Spec</TabsTrigger>
                </TabsList>
              </div>

              <TabsContent
                value="chat"
                className="flex-1 min-h-0 mt-0"
              >
                <SpecChat
                  spec={spec}
                  onViewSpec={() => openSpecPage(spec.id)}
                  className="h-full"
                />
              </TabsContent>

              <TabsContent
                value="spec"
                className="flex-1 min-h-0 mt-0"
              >
                <SpecPreview spec={spec} onOpenFullPage={closeDrawer} />
              </TabsContent>
            </Tabs>
          </>
        )}
      </SheetContent>
    </Sheet>
  )
}

// ============================================================================
// SpecPreview - read-only preview of draft_spec or final_spec
// ============================================================================

function SpecPreview({
  spec,
  onOpenFullPage,
}: {
  spec: NonNullable<ReturnType<typeof useSpec>['data']>
  onOpenFullPage: () => void
}) {
  const content = spec.final_spec || spec.draft_spec

  if (!content) {
    return (
      <div className="flex items-center justify-center h-48 text-muted-foreground">
        <div className="text-center space-y-1">
          <p className="text-sm">No spec generated yet</p>
          <p className="text-xs text-muted-foreground/70">
            Use the Chat tab to start refining with the agent
          </p>
        </div>
      </div>
    )
  }

  return (
    <div className="flex flex-col h-full">
      <div className="flex justify-end border-b px-4 py-2 flex-shrink-0">
        <Link
          to="/specs/$specId"
          params={{ specId: spec.id }}
          onClick={onOpenFullPage}
          className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground transition-colors"
        >
          <Maximize2 className="size-3.5" />
          Open full page
        </Link>
      </div>
      <div className="flex-1 min-h-0 overflow-y-auto">
        <div className="p-4">
          <Markdown content={content} />
        </div>
      </div>
    </div>
  )
}

// ============================================================================
// DrawerSkeleton
// ============================================================================

function DrawerSkeleton() {
  return (
    <div className="p-4 space-y-4">
      {/* Status badge */}
      <div className="flex items-center justify-between">
        <Skeleton className="h-5 w-20" />
      </div>
      {/* Title */}
      <Skeleton className="h-5 w-3/4" />
      {/* Description */}
      <div className="space-y-2">
        <Skeleton className="h-4 w-full" />
        <Skeleton className="h-4 w-2/3" />
      </div>
      {/* Tab area */}
      <div className="pt-4 space-y-3">
        <div className="flex gap-2">
          <Skeleton className="h-8 w-16" />
          <Skeleton className="h-8 w-16" />
        </div>
        <Skeleton className="h-48 w-full" />
      </div>
    </div>
  )
}
