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

/** The paragraphs of an agent's message, each line break as `<br>`, as Markdown shows them. */
function paragraphs(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll('p'), (p) => p.innerHTML)
}

describe('ChatMessageBubble', () => {
  it("shows the notes in the place of the machine block of a spec's run", () => {
    expect(paragraphs(renderMessage('assistant', `Added the endpoint.\nThe tests pass.\n\n${BLOCK}`))).toEqual([
      'Added the endpoint.<br>The tests pass.',
      'Also touched mail.ts.',
    ])
  })

  it('keeps the block of any other run, which nobody asked for, so it is content', () => {
    const text = `The server reads this:\n${BLOCK}`
    expect(paragraphs(renderMessage('assistant', text, false))).toEqual([text.replace(/\n/g, '<br>')])
  })

  it('keeps a message that only mentions a marker', () => {
    const text = 'I end every run with ---TASK_RESULT_START--- as asked.'
    expect(renderMessage('assistant', text).textContent).toBe(text)
  })

  it("keeps the user's message as it is", () => {
    const text = `Why do you print this?\n${BLOCK}`
    expect(renderMessage('user', text).textContent).toBe(text)
  })

  describe("an agent's message", () => {
    const REPLY = [
      'Added `multiply(a, b)` to **`src/calc.js`** and its test.',
      '',
      '- **Tests**: `npm test` passes',
      '- See [the docs](https://example.com/docs)',
      '',
      '```js',
      'assert.strictEqual(divide(-6, 3), -2);',
      '```',
    ].join('\n')

    it('shows its Markdown formatted, without the raw marks', () => {
      const shown = renderMessage('assistant', REPLY, false)

      expect(shown.querySelector('strong')).toHaveTextContent('src/calc.js')
      expect(shown.querySelector('p code')).toHaveTextContent('multiply(a, b)')
      expect(Array.from(shown.querySelectorAll('li'), (li) => li.textContent)).toEqual([
        'Tests: npm test passes',
        'See the docs',
      ])
      expect(shown.querySelector('a')).toHaveAttribute('href', 'https://example.com/docs')
      expect(shown.querySelector('pre code')).toHaveTextContent('assert.strictEqual(divide(-6, 3), -2);')
      expect(shown.textContent).not.toMatch(/\*\*|`|^- /m)
    })

    it('keeps a long code line inside its bubble, which scrolls it', () => {
      const shown = renderMessage('assistant', '```\n' + 'x'.repeat(400) + '\n```', false)

      expect(shown.querySelector('pre')).toHaveClass('overflow-x-auto')
      // A flex item grows to its content unless its minimum width is zero
      expect(shown.querySelector('pre')!.closest('.max-w-\\[85\\%\\]')).toHaveClass('min-w-0')
    })

    it('takes the colors for the log, which is dark in the light theme and light in the dark one', () => {
      const markdown = renderMessage('assistant', REPLY, false).querySelector('.prose')!

      expect(markdown).toHaveClass('not-dark:prose-invert')
      expect(markdown).not.toHaveClass('dark:prose-invert')
    })
  })

  it("leaves the user's Markdown as typed, since they type plain text", () => {
    const text = 'Use **bold** and `code`\n- not a list'
    const shown = renderMessage('user', text, false)

    expect(shown.textContent).toBe(text)
    expect(shown.querySelector('strong, code, li')).toBeNull()
  })
})
