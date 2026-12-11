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
import type { Spec } from '../../types'

interface AdjustConversationProps {
  spec: Spec
}

/**
 * Chat to ask for changes after generation. Each message makes the agent
 * regenerate the spec and tasks; its turns are short notes in `generate_messages`.
 */
export function AdjustConversation({ spec }: AdjustConversationProps) {
  const [message, setMessage] = useState('')
  const bottomRef = useRef<HTMLDivElement>(null)
  const queryClient = useQueryClient()
  const feedback = useSpecFeedback()

  const isWorking = spec.status === 'generating'
  const canSend = message.trim().length > 0 && !isWorking && !feedback.isPending

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth' })
  }, [spec.generate_messages.length])

  const submit = () => {
    if (!canSend) return
    feedback.mutate(
      { id: spec.id, message: message.trim() },
      {
        onSuccess: () => {
          setMessage('')
          // useSpecFeedback does not invalidate on its own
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
        {spec.generate_messages.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            Ask for changes to the spec or the tasks. The agent regenerates both, then validation runs again.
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
                    <Markdown content={m.content} />
                  )}
                </div>
              </li>
            ))}
          </ol>
        )}
        <div ref={bottomRef} />
      </div>

      <div className="space-y-2 border-t p-3">
        {isWorking && (
          <p role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            Agent is working…
          </p>
        )}
        <div className="flex gap-2">
          <Textarea
            value={message}
            onChange={(e) => setMessage(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder="Ask for changes…"
            aria-label="Ask for changes"
            disabled={isWorking}
            rows={1}
            className="max-h-32 min-h-10 resize-none text-sm"
          />
          <Button
            type="button"
            size="icon"
            aria-label="Send message"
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
