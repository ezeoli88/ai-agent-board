'use client'

import { useRef, type ComponentProps, type ReactNode } from 'react'
import { Badge } from '@/components/ui/badge'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { cn } from '@/lib/utils'

export type StageTab = 'chat' | 'document'

/** Which pane shows where only one fits. The state lives above the stages, so it survives a stage change. */
export interface StageTabProps {
  tab: StageTab
  onTabChange: (tab: StageTab) => void
}

interface StagePanesProps extends StageTabProps {
  /** A function when something in the chat opens the document. */
  chat: ReactNode | ((openDocument: () => void) => ReactNode)
  document: ReactNode
  /** Name of the document's tab, e.g. "Brief". */
  documentLabel: string
  /** A word on the document's tab when something in it waits for the user, e.g. "Ready". */
  documentMark?: string
}

/**
 * The chat and the document it is about, side by side, as tall as the panel.
 * Each pane scrolls on its own (see `PaneScroll`), so nothing that appears in
 * one moves the other. Goes in a flex column that scrolls: the panes are taller
 * than a panel where their fixed parts leave no room for the parts that scroll.
 *
 * The panel's width decides, not the window's: below `@panes` (`globals.css`) the
 * panes become two tabs. Both stay mounted, so what the user was writing survives a
 * tab change. The tabs hide with CSS only, which is why both panes are tab
 * panels in the side by side layout too.
 */
export function StagePanes({
  tab,
  onTabChange,
  chat,
  document: documentPane,
  documentLabel,
  documentMark,
}: StagePanesProps) {
  const documentTabRef = useRef<HTMLButtonElement>(null)

  const openDocument = () => {
    onTabChange('document')
    // What opened it gets hidden with the chat, and the focus would be lost with it.
    documentTabRef.current?.focus()
  }

  return (
    <Tabs
      value={tab}
      // Radix types the value as a string; the two triggers below are the only source.
      onValueChange={(value) => onTabChange(value as StageTab)}
      // Thin native scrollbars, also in the boxes that scroll inside the panes.
      className="@container flex-1 gap-0 **:[scrollbar-width:thin]"
    >
      <div className="shrink-0 border-b px-4 py-2 @panes:hidden">
        <TabsList className="w-full">
          <TabsTrigger value="chat">Chat</TabsTrigger>
          <TabsTrigger ref={documentTabRef} value="document">
            {documentLabel} {documentMark && <Badge variant="warning">{documentMark}</Badge>}
          </TabsTrigger>
        </TabsList>
      </div>
      <div className="flex min-h-0 flex-1">
        <Pane value="chat" className="flex-5 @panes:border-r">
          {typeof chat === 'function' ? chat(openDocument) : chat}
        </Pane>
        <Pane value="document" className="flex-7">
          {documentPane}
        </Pane>
      </div>
    </Tabs>
  )
}

function Pane({ className, ...props }: Omit<ComponentProps<typeof TabsContent>, 'value'> & { value: StageTab }) {
  return (
    <TabsContent
      forceMount
      // Radix makes the panel focusable, but the keyboard scrolls the `PaneScroll` inside it.
      tabIndex={undefined}
      className={cn(
        'flex min-h-0 min-w-0 flex-col data-[state=inactive]:hidden @panes:data-[state=inactive]:flex',
        className,
      )}
      {...props}
    />
  )
}

/** A region needs a name. */
type PaneScrollProps = Omit<ComponentProps<'div'>, 'role' | 'tabIndex'> &
  ({ 'aria-label': string } | { 'aria-labelledby': string })

/**
 * The part of a pane that scrolls: it takes the height that the fixed parts
 * next to it leave, and never less than its minimum. Long words and paths wrap;
 * code blocks and tables scroll inside their own box (see `Markdown`).
 */
export function PaneScroll({ className, ...props }: PaneScrollProps) {
  return (
    <div
      role="region"
      // Scrolls with the keyboard too.
      tabIndex={0}
      className={cn(
        // `relative`: screen-reader-only content is absolutely positioned, and
        // without it that content would make the panel around the panes scroll.
        // `basis-0` and not `flex-1`, whose 0% would count all of the content
        // in the height that the panes need.
        'relative min-h-32 grow basis-0 overflow-y-auto p-4 wrap-break-word outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset',
        className,
      )}
      {...props}
    />
  )
}
