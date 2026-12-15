'use client'

import { Loader2, Send } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useDraftText } from '@/stores/draft-store'
import { useIsSendingSpecFeedback, useSpecFeedback } from '../../hooks/use-spec-actions'
import { useChatScroll } from '../../hooks/use-chat-scroll'
import { getListHint } from '../../lib/stage'
import type { Spec } from '../../types'
import { PaneScroll } from './stage-panes'
import { UnsavedEditReason } from './unsaved-edit-reason'

interface AdjustConversationProps {
  spec: Spec
  /** Holds the message back: the agent rewrites the spec, and an edit of it would be lost. */
  hasUnsavedEdit?: boolean
  /** Brings the spec to the front where only one pane fits. */
  onOpenSpec: () => void
}

/**
 * Chat to ask for changes after generation. Each message makes the agent
 * regenerate the spec and tasks; its turns are short notes in `generate_messages`.
 */
export function AdjustConversation({ spec, hasUnsavedEdit = false, onOpenSpec }: AdjustConversationProps) {
  const message = useDraftText(`spec-adjust:${spec.id}`)
  const feedback = useSpecFeedback()
  const isSending = useIsSendingSpecFeedback(spec.id)

  const isWorking = spec.status === 'generating'
  const canSend = message.text.trim().length > 0 && !isWorking && !hasUnsavedEdit && !isSending
  const blockedReasonId = hasUnsavedEdit ? 'chat-blocked-reason' : undefined

  const listRef = useChatScroll(spec.generate_messages.length, isWorking)

  const submit = () => {
    if (!canSend) return
    // The promise, because the message takes the spec to another stage, and TanStack
    // Query skips the callbacks of `mutate` once this is unmounted.
    feedback.mutateAsync({ id: spec.id, message: message.text.trim() }).then(
      () => message.removeSent(message.text),
      (err: Error) => toast.error(err.message),
    )
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <PaneScroll ref={listRef} aria-label="Chat messages">
        {spec.generate_messages.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            Ask for changes to the spec or the tasks. The agent rewrites both, then checks for gaps again.
          </p>
        ) : (
          <ol className="space-y-3" aria-label="Adjust conversation">
            {spec.generate_messages.map((m, i) => (
              <li key={`${m.at}-${i}`} className={cn('flex', m.role === 'user' ? 'justify-end' : 'justify-start')}>
                <div
                  className={cn(
                    'max-w-[85%] rounded-lg px-3 py-2 text-sm',
                    m.role === 'user' ? 'bg-primary text-primary-foreground' : 'bg-muted',
                  )}
                >
                  {m.role === 'user' ? (
                    <p className="whitespace-pre-wrap break-words">{m.content}</p>
                  ) : (
                    <Markdown content={m.content} lineBreaks />
                  )}
                </div>
              </li>
            ))}
          </ol>
        )}
      </PaneScroll>

      {!isWorking && (
        // How the last run ended, and what to do about it, is next to the spec.
        // Side by side, that is already on screen.
        <div className="flex shrink-0 items-center justify-between gap-3 border-t px-4 py-3 @panes:hidden">
          <p className="text-sm text-muted-foreground">{getListHint(spec).text}</p>
          <Button type="button" size="sm" variant="outline" onClick={onOpenSpec}>
            Open the spec
          </Button>
        </div>
      )}

      <div className="shrink-0 space-y-2 border-t px-4 py-3">
        {isWorking && (
          <p role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            Agent is working…
          </p>
        )}
        {hasUnsavedEdit && <UnsavedEditReason id="chat-blocked-reason" document="spec" />}
        <div className="flex gap-2">
          <Textarea
            value={message.text}
            onChange={(e) => message.change(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder="Ask for changes…"
            aria-label="Ask for changes"
            aria-describedby={blockedReasonId}
            disabled={isWorking}
            // What is on its way stays here, and cannot change, until the server has it.
            readOnly={isSending}
            rows={1}
            className="max-h-32 min-h-10 resize-none text-sm"
          />
          <Button
            type="button"
            size="icon"
            aria-label="Send message"
            aria-describedby={blockedReasonId}
            className="shrink-0 self-end"
            disabled={!canSend}
            onClick={submit}
          >
            {isSending ? (
              <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
            ) : (
              <Send className="h-4 w-4" aria-hidden="true" />
            )}
          </Button>
        </div>
      </div>
    </div>
  )
}
