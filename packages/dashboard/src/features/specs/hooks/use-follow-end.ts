'use client'

import { useCallback, useRef } from 'react'

/** Distance from the end (px) that still counts as "at the end". */
const END_SLACK_PX = 16

/**
 * Keeps an element that scrolls at its end while its content or its size
 * changes. When the user scrolls up, it stays there instead, also after its tab
 * was in the back; scrolling back to the end resumes the following.
 *
 * It sets the element's own `scrollTop`: `scrollIntoView` would also scroll
 * everything around the element.
 */
export function useFollowEnd<T extends HTMLElement>() {
  const elementRef = useRef<T>(null)
  const isFollowingRef = useRef(true)
  /** Where the scroll was left, by the user or by this hook. */
  const scrollTopRef = useRef(0)

  /** Goes to the end, unless the user has scrolled up. */
  const followEnd = useCallback(() => {
    const element = elementRef.current
    if (!element || !isFollowingRef.current) return
    element.scrollTop = element.scrollHeight
    scrollTopRef.current = element.scrollTop
  }, [])

  /** Goes to the end, also when the user has scrolled up. */
  const goToEnd = useCallback(() => {
    isFollowingRef.current = true
    followEnd()
  }, [followEnd])

  const ref = useCallback(
    (element: T | null) => {
      elementRef.current = element
      if (!element) return
      isFollowingRef.current = true
      // The size at the last report. No height: in a tab that is in the back.
      let width = 0
      let height = 0

      // A new size can move the scroll too, with an event before or after its
      // report. Only the user's own scrolls say whether to follow.
      const handleScroll = () => {
        const isResized = element.clientWidth !== width || element.clientHeight !== height
        if (isResized || element.scrollTop === scrollTopRef.current) return
        scrollTopRef.current = element.scrollTop
        const distance = element.scrollHeight - element.scrollTop - element.clientHeight
        isFollowingRef.current = distance <= END_SLACK_PX
      }
      const observer = new ResizeObserver(() => {
        const wasHidden = height === 0
        width = element.clientWidth
        height = element.clientHeight
        if (height === 0) return
        if (isFollowingRef.current) return followEnd()
        if (wasHidden) element.scrollTop = scrollTopRef.current
        scrollTopRef.current = element.scrollTop
      })
      element.addEventListener('scroll', handleScroll, { passive: true })
      observer.observe(element)
      return () => {
        element.removeEventListener('scroll', handleScroll)
        observer.disconnect()
        elementRef.current = null
      }
    },
    [followEnd],
  )

  return { ref, followEnd, goToEnd }
}
