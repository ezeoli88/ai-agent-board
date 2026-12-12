# Spec Markdown View Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Render the agent's spec Markdown as a formatted document, on `/specs/$specId` and in the drawer's Spec tab, and make "View Spec →" open that page.

**Architecture:** One shared `<Markdown>` component (react-markdown + remark-gfm, styled with `@tailwindcss/typography`) replaces the regex converter in `spec-editor.tsx` and the `<pre>` in the drawer. The drawer navigates with TanStack Router.

**Tech Stack:** React 19, Vite, Tailwind v4, TanStack Router, Vitest + Testing Library.

**Spec:** `docs/superpowers/specs/2026-12-11-spec-markdown-view-design.md`

## Global Constraints

- New dependencies: exactly `react-markdown`, `remark-gfm` (dependencies) and `@tailwindcss/typography` (devDependency).
- No raw HTML rendering (no `rehype-raw`), no `dangerouslySetInnerHTML`, keep react-markdown's default `urlTransform`.
- Out of scope: syntax highlighting, table of contents, Markdown in chat bubbles.

## Review Focus

- A table wider than the drawer: scrolls horizontally inside its wrapper, does not widen the drawer.
- A long code line: scrolls inside the `<pre>`.
- `# comment` inside a fenced code block: stays code, not a heading.
- A `javascript:` link in agent output: rendered without a dangerous `href`.
- A spec with no content: the existing empty states still show.

---

### Task 1: Shared Markdown component

**Files:**
- Modify: `packages/dashboard/package.json`, `packages/dashboard/src/app/globals.css` (add `@plugin "@tailwindcss/typography";` after the imports)
- Create: `packages/dashboard/src/components/shared/markdown.tsx`
- Test: `packages/dashboard/src/components/shared/__tests__/markdown.test.tsx`

**Interfaces:**
- Produces: `export function Markdown({ content, className }: { content: string; className?: string }): JSX.Element` — root `div` with `prose prose-sm dark:prose-invert max-w-none` plus `className`.

- [ ] **Step 1: Write the failing tests**: `renders GFM tables` (a `| a | b |` table → `getByRole('table')`, cells present); `keeps headings inside code blocks as code` (```` ```bash\n# install\n``` ```` → no `heading` named "install", text inside a `code`); `drops javascript: links` (`[x](javascript:alert(1))` → link has no `href` starting with `javascript:`); `opens external links in a new tab` (`[docs](https://example.com)` → `target="_blank"`, `rel` contains `noopener`); `wraps tables so they scroll horizontally` (table's parent has class `overflow-x-auto`).
- [ ] **Step 2: Run** `npx vitest run src/components/shared/__tests__/markdown.test.tsx` — expected FAIL (module not found).
- [ ] **Step 3: Install** `npm i react-markdown remark-gfm -w packages/dashboard` and `npm i -D @tailwindcss/typography -w packages/dashboard`; add the `@plugin` line.
- [ ] **Step 4: Implement `Markdown`** with `remarkPlugins={[remarkGfm]}` and `components` overrides: `a` (new tab), `table` (wrapped in `div.overflow-x-auto`), `pre` (`bg-muted`, `overflow-x-auto`), inline `code` (`bg-muted`, no prose backticks).
- [ ] **Step 5: Run** the test file — expected PASS.

### Task 2: Spec page renders Markdown

**Files:**
- Modify: `packages/dashboard/src/features/specs/components/spec-editor.tsx` (delete `renderMarkdownToHtml`, preview renders `<Markdown content={...} />`)
- Modify: `packages/dashboard/src/features/specs/components/spec-detail.tsx` (root wrapper limited to a reading width, `max-w-4xl mx-auto`)
- Test: `packages/dashboard/src/features/specs/components/__tests__/spec-editor.test.tsx`

**Interfaces:**
- Consumes: `Markdown` from Task 1.

- [ ] **Step 1: Write the failing test** `renders the spec as formatted markdown in preview`: `SpecEditor` with content `'# Title\n\n| a | b |\n|---|---|\n| 1 | 2 |'`, `readOnly` → `getByRole('heading', { name: 'Title' })` and `getByRole('table')`.
- [ ] **Step 2: Run** it — expected FAIL (no table).
- [ ] **Step 3: Implement** the swap; the edit-mode live preview path is removed with the converter (edit mode shows only the textarea, as today).
- [ ] **Step 4: Run** it — expected PASS.

### Task 3: Drawer renders Markdown and links to the page

**Files:**
- Modify: `packages/dashboard/src/features/specs/components/spec-drawer.tsx` (`SpecPreview` uses `<Markdown>`, delete `MarkdownContent`, add an "Open full page" `Link` to `/specs/$specId` that closes the drawer; `onViewSpec` closes the drawer and navigates to `/specs/$specId`)
- Modify: `packages/dashboard/src/features/specs/components/__tests__/cancel-spec-button.test.tsx`, `delete-spec-button.test.tsx` (render `SpecDrawer` with `renderWithRouterProviders`)
- Test: `packages/dashboard/src/features/specs/components/__tests__/spec-drawer.test.tsx`

**Interfaces:**
- Consumes: `Markdown` from Task 1; `useSpecUIStore` `openDrawer(id)` / `closeDrawer()`.

- [ ] **Step 1: Write the failing tests**: `View Spec opens the spec page and closes the drawer` (spec `ready` with `draft_spec`, click "View Spec" → `router.state.location.pathname === '/specs/spec-1'`, `useSpecUIStore.getState().drawerSpecId === null`); `the Spec tab renders the markdown` (click tab "Spec" → `getByRole('heading', { name: 'Title' })`); `the Spec tab links to the full page` (link "Open full page" has `href="/specs/spec-1"`).
- [ ] **Step 2: Run** — expected FAIL.
- [ ] **Step 3: Implement** the drawer changes; switch the two existing drawer test files to `renderWithRouterProviders`.
- [ ] **Step 4: Run** `npx vitest run src/features/specs` — expected PASS.

### Task 4: Verify

- [ ] `npx vitest run` in `packages/dashboard` — all pass.
- [ ] `npx vite build` in `packages/dashboard` — succeeds.
- [ ] In the running app: open a Ready spec, click "View Spec", check headings, lists, tables and code render.
