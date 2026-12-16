import { describe, expect, it } from 'vitest'
import { render, screen } from '@/test/test-utils'
import { useChatScroll } from '../use-chat-scroll'
import { hide, layOut, reportSize, scrollTo, setSize } from './fake-layout'

interface ChatProps {
  lastEntry?: string
  isRunning?: boolean
}

function Chat({ lastEntry = 'first', isRunning = false }: ChatProps) {
  return <div ref={useChatScroll(lastEntry, isRunning)} data-testid="chat" />
}

describe('useChatScroll', () => {
  it('goes to the end when an entry is added, even after the user scrolled up', () => {
    const { rerender } = render(<Chat lastEntry="first" />)
    const chat = screen.getByTestId('chat')
    layOut(chat, 500, 100)
    scrollTo(chat, 50)

    rerender(<Chat lastEntry="second" />)
    expect(chat.scrollTop).toBe(500)
  })

  it('goes to the end when a run starts, but not when it ends', () => {
    const { rerender } = render(<Chat />)
    const chat = screen.getByTestId('chat')
    layOut(chat, 500, 100)
    scrollTo(chat, 50)

    rerender(<Chat isRunning />)
    expect(chat.scrollTop).toBe(500)

    scrollTo(chat, 50)
    rerender(<Chat />)
    expect(chat.scrollTop).toBe(50)
  })

  describe('at the end', () => {
    it('stays there when the chat gets shorter', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 400)

      // E.g. the Retry box appears below it.
      layOut(chat, 500, 60)
      expect(chat.scrollTop).toBe(500)
    })

    it('stays there when the browser scrolls before it reports the new size', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 1264, 533)
      scrollTo(chat, 731)

      // From tabs to side by side: what Chrome does in a window that gets wider.
      setSize(chat, 1797, 533)
      Object.defineProperty(chat, 'clientWidth', { configurable: true, get: () => 340 })
      scrollTo(chat, 1180)
      reportSize()
      expect(chat.scrollTop).toBe(1797)
    })

    it('is there when its tab comes back to the front', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 400)

      hide(chat)
      layOut(chat, 500, 100)
      expect(chat.scrollTop).toBe(500)
    })
  })

  describe('after the user scrolled up', () => {
    it('stays there when the chat changes size', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 50)

      layOut(chat, 500, 60)
      expect(chat.scrollTop).toBe(50)
    })

    it('does not take a scroll by the browser for one by the user', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 50)

      // So tall that the browser has to move it, and the end is in view.
      setSize(chat, 500, 460)
      chat.scrollTop = 40
      reportSize()
      scrollTo(chat, 40)

      layOut(chat, 500, 100)
      expect(chat.scrollTop).toBe(40)
    })

    it('is where it was when its tab comes back to the front', () => {
      render(<Chat />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 50)

      hide(chat)
      layOut(chat, 500, 100)
      expect(chat.scrollTop).toBe(50)

      layOut(chat, 500, 60)
      expect(chat.scrollTop).toBe(50)
    })

    it('is at the end if an entry was added while its tab was in the back', () => {
      const { rerender } = render(<Chat lastEntry="first" />)
      const chat = screen.getByTestId('chat')
      layOut(chat, 500, 100)
      scrollTo(chat, 50)

      hide(chat)
      rerender(<Chat lastEntry="second" />)
      layOut(chat, 800, 100)
      expect(chat.scrollTop).toBe(800)
    })
  })
})
