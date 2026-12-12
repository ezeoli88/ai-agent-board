'use client'

import { useEffect, useRef, useState } from 'react'
import { Loader2, Send } from 'lucide-react'
import { useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useSpecFeedback } from '../../hooks/use-spec-actions'
import { specKeys } from '../../hooks/query-keys'
import type { SpecLogEntry } from '../../hooks/use-spec-sse'
import type { Spec } from '../../types'
import { SpecRunLog } from './spec-run-log'

/**
 * `nearest`, not the default `start`: the panel around the chat scrolls too, and
 * on a narrow screen the aside is below the chat, so `start` would move the end
 * of the chat to the top of the panel and the chat itself out of view.
 */
const SCROLL_TO_END: ScrollIntoViewOptions = { behavior: 'smooth', block: 'nearest' }

interface RefineConversationProps {
  spec: Spec
  /** Output of the spec's latest run, oldest first. Shown only while it runs. */
  logs: SpecLogEntry[]
}

/**
 * The refine dialogue: the agent asks one question per turn and the user answers.
 * Questions exist only in `spec.refine_messages`, so the list comes from the spec.
 * While the agent runs, its live output (`logs`) follows the list as the turn in
 * progress, and it goes away when the run ends.
 */
export function RefineConversation({ spec, logs }: RefineConversationProps) {
  const [answer, setAnswer] = useState('')
  const bottomRef = useRef<HTMLDivElement>(null)
  const queryClient = useQueryClient()
  const feedback = useSpecFeedback()

  const isThinking = spec.status === 'generating'
  const canSend = answer.trim().length > 0 && !isThinking && !feedback.isPending

  useEffect(() => {
    bottomRef.current?.scrollIntoView(SCROLL_TO_END)
  }, [spec.refine_messages.length])

  // Brings the log into view when a run starts. Not when it ends: a failed run
  // adds no message, and scrolling would move its Retry button out of view.
  useEffect(() => {
    if (isThinking) bottomRef.current?.scrollIntoView(SCROLL_TO_END)
  }, [isThinking])

  const submit = () => {
    if (!canSend) return
    const message = answer.trim()
    feedback.mutate(
      { id: spec.id, message },
      {
        onSuccess: () => {
          setAnswer('')
          // The server already stored the answer and started the next turn
          queryClient.invalidateQueries({ queryKey: specKeys.detail(spec.id) })
          queryClient.invalidateQueries({ queryKey: specKeys.lists() })
        },
        onError: (err) => toast.error(err.message),
      },
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        <ol className="space-y-3" aria-label="Questions and answers">
          {spec.refine_messages.map((m, i) => (
            <li
              key={`${m.at}-${i}`}
              className={cn('flex', m.role === 'user' ? 'justify-end' : 'justify-start')}
            >
              <div
                className={cn(
                  'max-w-[85%] rounded-lg px-3 py-2 text-sm',
                  m.role === 'user' ? 'bg-primary text-primary-foreground' : 'bg-muted',
                )}
              >
                {m.role === 'user' ? (
                  <p className="whitespace-pre-wrap break-words">{m.content}</p>
                ) : (
                  <Markdown content={m.content} />
                )}
              </div>
            </li>
          ))}
        </ol>
        {isThinking && (
          // Reserves the log's max height: the scroll above happens once, when
          // the run starts, so a log that grew later would end up out of view.
          // A short log sits at the bottom of that space: on a short screen the
          // top of it is above the visible area.
          <div className="mt-3 flex min-h-64 flex-col justify-end">
            <SpecRunLog logs={logs} />
          </div>
        )}
        {/* The margin leaves room for the answer box, which is below this area. */}
        <div ref={bottomRef} className="scroll-mb-24" />
      </div>

      <div className="space-y-2 border-t p-3">
        {isThinking && (
          <p role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            Agent is thinking…
          </p>
        )}
        <div className="flex gap-2">
          <Textarea
            value={answer}
            onChange={(e) => setAnswer(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder="Answer the agent…"
            aria-label="Your answer"
            disabled={isThinking}
            rows={1}
            className="max-h-32 min-h-10 resize-none text-sm"
          />
          <Button
            type="button"
            size="icon"
            aria-label="Send answer"
            className="shrink-0 self-end"
            disabled={!canSend}
            onClick={submit}
          >
            {feedback.isPending ? (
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
