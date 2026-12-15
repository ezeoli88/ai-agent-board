'use client'

import { useEffect } from 'react'
import { useQueryClient } from '@tanstack/react-query'

/**
 * Reloads the server's data when the server restarts (`server-restart`, sent by
 * `lib/api-client.ts` when X-Server-ID changes). The page stays, with whatever
 * the user is writing in it. Only if the new list of repos does not have the
 * selected one does `MainLayout` go to /repos.
 */
export function ServerRestartDetector() {
  const queryClient = useQueryClient()

  useEffect(() => {
    const handleRestart = () => {
      // The requests on their way are answered by the new server. Cancelling them, the
      // default, would ask for everything twice: they are how the restart was noticed.
      void queryClient.invalidateQueries(undefined, { cancelRefetch: false })
    }

    window.addEventListener('server-restart', handleRestart)
    return () => window.removeEventListener('server-restart', handleRestart)
  }, [queryClient])

  return null
}
