'use client'

import { useState, type ReactNode } from 'react'
import { Loader2, Send } from 'lucide-react'
import { useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useSpecFeedback } from '../../hooks/use-spec-actions'
import { useIsUploadingSpecAttachments } from '../../hooks/use-spec-attachments'
import { specKeys } from '../../hooks/query-keys'
import { useChatScroll } from '../../hooks/use-chat-scroll'
import { isBriefReady, needsBriefConfirm } from '../../lib/stage'
import type { SpecLogEntry } from '../../hooks/use-spec-sse'
import type { Spec } from '../../types'
import { InputWithAttachments } from './input-with-attachments'
import { SecurityWarnings } from './security-warnings'
import { SpecRunLog } from './spec-run-log'
import { PaneScroll } from './stage-panes'

interface RefineConversationProps {
  spec: Spec
  /** Output of the spec's latest run, oldest first. Shown only while it runs. */
  logs: SpecLogEntry[]
  /** Shown right above the answer box, where it does not scroll away. */
  notice?: ReactNode
  /** True while something else than a message, e.g. Retry, is starting a run. */
  isStarting?: boolean
  /** Brings the brief to the front where only one pane fits. */
  onOpenBrief?: () => void
}

/**
 * The refine dialogue: the agent asks one question per turn and the user answers.
 * Questions exist only in `spec.refine_messages`, so the list comes from the spec.
 * While the agent runs, its live output (`logs`) follows the list as the turn in
 * progress, and it goes away when the run ends. A brief to confirm ends the list
 * with a note that is not stored: the server adds no message for the brief.
 */
export function RefineConversation({
  spec,
  logs,
  notice,
  isStarting = false,
  onOpenBrief,
}: RefineConversationProps) {
  const [answer, setAnswer] = useState('')
  const queryClient = useQueryClient()
  const feedback = useSpecFeedback()
  const isUploading = useIsUploadingSpecAttachments(spec.id)

  const isThinking = spec.status === 'generating'
  const hasReadyNote = needsBriefConfirm(spec)
  const canSend = answer.trim().length > 0 && !isThinking && !isUploading && !feedback.isPending

  const listRef = useChatScroll(`${spec.refine_messages.length} ${hasReadyNote}`, isThinking)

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
    <div className="flex min-h-0 flex-1 flex-col">
      {/* Side by side, the warnings are already on screen, in the other pane. */}
      <SecurityWarnings
        state={spec.brief_state}
        className="mx-4 my-2 max-h-20 shrink-0 overflow-y-auto @panes:hidden"
      />
      <PaneScroll ref={listRef} aria-label="Chat messages">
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
          // Reserves the log's max height: the list scrolls to its end once, when
          // the run starts, so a log that grew later would end up out of view.
          // A short log sits at the bottom of that space: on a short screen the
          // top of it is above the visible area.
          <div className="mt-3 flex min-h-64 flex-col justify-end">
            <SpecRunLog logs={logs} />
          </div>
        )}
        {hasReadyNote && (
          <div className="mt-3 flex flex-col items-start gap-2 rounded-lg border p-3 text-sm">
            <p role="status">The brief is ready. Read it and confirm it to write the spec, or ask for changes here.</p>
            {/* Side by side, the brief is already on screen. */}
            <Button type="button" size="sm" variant="outline" className="@panes:hidden" onClick={onOpenBrief}>
              Open the brief
            </Button>
          </div>
        )}
      </PaneScroll>

      {notice && <div className="shrink-0 border-t px-4 py-3">{notice}</div>}

      <div className="shrink-0 space-y-2 border-t px-4 py-3">
        {isThinking && (
          <p role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            Agent is thinking…
          </p>
        )}
        <InputWithAttachments spec={spec} isStarting={isStarting || feedback.isPending}>
          <Textarea
            value={answer}
            onChange={(e) => setAnswer(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder={isBriefReady(spec) ? 'Ask for changes to the brief…' : 'Answer the agent…'}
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
        </InputWithAttachments>
      </div>
    </div>
  )
}
