/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** The server's origin, when the dashboard is served from another one (the Vite dev server). */
  readonly VITE_API_BASE_URL?: string
}

interface ImportMeta {
  readonly env: ImportMetaEnv
}
