import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { RouterProvider } from '@tanstack/react-router'
import { router } from './router'
import { initializeAuth, getAuthToken } from './lib/auth'
import './app/globals.css'

// Extract and store auth token before rendering
initializeAuth()

/**
 * Stores the server's id before the first render, so a restart that happened
 * while the app was closed is not taken for one under an open page (see
 * `ServerRestartDetector`). It never redirects: the router guard and MainLayout
 * decide whether the page has a repo to work with, and the pages show the errors.
 */
async function bootAndRender() {
  try {
    const token = getAuthToken()
    const headers: Record<string, string> = { 'Content-Type': 'application/json' }
    if (token) headers['Authorization'] = `Bearer ${token}`

    const response = await fetch(`${window.location.origin}/api/repos`, {
      headers,
      cache: 'no-store',
    })
    const serverId = response.headers.get('X-Server-ID')
    if (serverId) localStorage.setItem('agent-board-server-id', serverId)
  } catch {
    // Network error: the server might not be ready yet, render anyway
  }

  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  )
}

bootAndRender()
