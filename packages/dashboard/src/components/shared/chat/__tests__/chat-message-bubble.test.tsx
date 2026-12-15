import { describe, expect, it } from 'vitest'
import { render } from '@testing-library/react'
import type { ChatMessageEvent } from '@dash-agent/shared'
import { ChatMessageBubble } from '../chat-message-bubble'

const BLOCK =
  '---TASK_RESULT_START---\n{"result":"done","tests":"pass","notes":"Also touched mail.ts."}\n---TASK_RESULT_END---'

function renderMessage(role: ChatMessageEvent['role'], content: string, isSpecRun = true) {
  const message: ChatMessageEvent = { id: 'm1', role, content, timestamp: '2026-12-13T09:00:00Z' }
  return render(<ChatMessageBubble message={message} isSpecRun={isSpecRun} />).container
}

describe('ChatMessageBubble', () => {
  it("shows the notes in the place of the machine block of a spec's run", () => {
    expect(renderMessage('assistant', `Added the endpoint.\nThe tests pass.\n\n${BLOCK}`).textContent).toBe(
      'Added the endpoint.\nThe tests pass.\n\nAlso touched mail.ts.',
    )
  })

  it('keeps the block of any other run, which nobody asked for, so it is content', () => {
    const text = `The server reads this:\n${BLOCK}`
    expect(renderMessage('assistant', text, false).textContent).toBe(text)
  })

  it('keeps a message that only mentions a marker', () => {
    const text = 'I end every run with ---TASK_RESULT_START--- as asked.'
    expect(renderMessage('assistant', text).textContent).toBe(text)
  })

  it("keeps the user's message as it is", () => {
    const text = `Why do you print this?\n${BLOCK}`
    expect(renderMessage('user', text).textContent).toBe(text)
  })
})
