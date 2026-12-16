import { Markdown } from '@/components/shared/markdown'
import { taskResultsToNotes } from '@/lib/strip-agent-blocks'
import type { ChatMessageEvent } from '@dash-agent/shared'

interface ChatMessageBubbleProps {
  message: ChatMessageEvent
  /** The agent runs a card of a spec: only those runs end with a `TASK_RESULT` block for the server. */
  isSpecRun?: boolean
}

export function ChatMessageBubble({ message, isSpecRun = false }: ChatMessageBubbleProps) {
  if (message.role === 'system') {
    return (
      <div className="flex justify-center py-1.5">
        <span className="text-xs text-zinc-400 dark:text-zinc-500 italic">
          {message.content}
        </span>
      </div>
    )
  }

  if (message.role === 'user') {
    return (
      <div className="flex justify-end py-1.5">
        <div className="max-w-[85%] rounded-lg px-3 py-2 bg-blue-600 dark:bg-blue-500 text-white dark:text-white">
          <p className="text-sm whitespace-pre-wrap break-words">{message.content}</p>
        </div>
      </div>
    )
  }

  // assistant: agents write Markdown. The user types plain text, so theirs stays as typed.
  const text = isSpecRun ? taskResultsToNotes(message.content) : message.content
  if (!text) return null
  return (
    <div className="flex justify-start py-1.5">
      {/* min-w-0: a long code line scrolls inside its block instead of widening the bubble */}
      <div className="min-w-0 max-w-[85%] rounded-lg px-3 py-2 bg-zinc-800 dark:bg-zinc-200 text-zinc-100 dark:text-zinc-900">
        {/* The log is dark in the light theme and light in the dark one: inverse colors */}
        <Markdown content={text} lineBreaks inverse className="break-words" />
      </div>
    </div>
  )
}
