'use client'

import { useLayoutEffect } from 'react'
import { useFollowEnd } from './use-follow-end'

/**
 * Scrolls a chat's list to its end when an entry is added or a run starts, even
 * if the user has scrolled up, and keeps it there otherwise (see `useFollowEnd`).
 *
 * @param lastEntry Changes when something is added at the end of the list.
 * @param isRunning Whether the agent is running.
 * @returns The ref for the element that scrolls.
 */
export function useChatScroll(lastEntry: string | number, isRunning: boolean) {
  const { ref, goToEnd } = useFollowEnd<HTMLDivElement>()

  // Before paint, so a new entry never shows for a frame at the old scroll.
  useLayoutEffect(() => {
    goToEnd()
  }, [lastEntry, goToEnd])

  // Not when a run ends: the user may be reading something above.
  useLayoutEffect(() => {
    if (isRunning) goToEnd()
  }, [isRunning, goToEnd])

  return ref
}
