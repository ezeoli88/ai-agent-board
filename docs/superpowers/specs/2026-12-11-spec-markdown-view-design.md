# Spec markdown view — design

Date: 2026-12-11 · Size: small change · Status: approved

## Intent

The spec the agent generates is Markdown, but the dashboard shows it as raw text.
The user wants a separate, pleasant place to read how the spec turned out.

## What exists today

- The drawer's "View Spec →" only switches to the drawer's Spec tab, which shows
  the Markdown in a `<pre>`.
- `/specs/$specId` (`spec-detail.tsx`) already has a preview/edit toggle, an
  editable title, "Continue Refining" and "Send to Code", but nothing on the spec
  board links to it.
- Its preview uses a hand-written regex converter (`spec-editor.tsx`): no tables or
  nested lists, `# comment` lines inside code blocks become headings, and
  `javascript:` links from agent output pass through.
- `prose` classes are used but `@tailwindcss/typography` is not installed, so they
  do nothing.

## Goals

- Render spec Markdown properly (GFM: tables, task lists, nested lists, code).
- "View Spec →" opens the full page `/specs/$specId`.
- The drawer's Spec tab also renders the Markdown, with a link to the full page.
- Safe by default: no raw HTML, unsafe URLs dropped.

## Non-goals

Syntax highlighting, a table of contents, Markdown in chat bubbles.

## Approaches

1. **`react-markdown` + `remark-gfm` + `@tailwindcss/typography` (chosen).**
   React elements, no `dangerouslySetInnerHTML`, raw HTML ignored and unsafe URLs
   stripped by default. Costs three dependencies (~45 KB gzip).
2. Improve the regex converter: tables, nesting and URL safety amount to writing a
   parser. Rejected.
3. `marked` + `DOMPurify`: smaller, but needs `dangerouslySetInnerHTML` and manual
   sanitizing. Rejected.

## Design

- `components/shared/markdown.tsx`: `<Markdown content className />`, renders with
  `react-markdown` + `remark-gfm` inside `prose prose-sm dark:prose-invert`, with
  overrides so code blocks, inline code and tables match the theme tokens. External
  links open in a new tab.
- `globals.css`: `@plugin "@tailwindcss/typography";`.
- `spec-editor.tsx`: preview uses `<Markdown>`; the regex converter is deleted.
  Preview shows the saved content, as before (the converter's branch for unsaved
  edits never ran).
- Markdown images render as links, so agent output cannot make the browser fetch
  a remote URL.
- `spec-detail.tsx`: content limited to a comfortable reading width.
- `spec-drawer.tsx`: Spec tab renders `<Markdown>` plus an "Open full page" link;
  `SpecChat`'s `onViewSpec` navigates to `/specs/$specId`.

## Left to the builder

Exact reading width and the precise typography overrides.
