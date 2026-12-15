import { describe, it, expect } from 'vitest'
import { render, screen } from '@testing-library/react'
import { Markdown } from '../markdown'

describe('Markdown', () => {
  it('renders GFM tables', () => {
    render(<Markdown content={'| Field | Type |\n|---|---|\n| id | string |'} />)

    const table = screen.getByRole('table')
    expect(table).toHaveTextContent('Field')
    expect(screen.getByRole('cell', { name: 'string' })).toBeInTheDocument()
  })

  it('keeps headings inside code blocks as code', () => {
    render(<Markdown content={'```bash\n# install\nnpm i\n```'} />)

    expect(screen.queryByRole('heading', { name: 'install' })).not.toBeInTheDocument()
    expect(screen.getByText(/# install/).closest('code')).not.toBeNull()
  })

  it('drops javascript: links', () => {
    render(<Markdown content={'[click me](javascript:alert(1))'} />)

    const href = screen.getByText('click me').closest('a')?.getAttribute('href') ?? ''
    expect(href.toLowerCase()).not.toContain('javascript:')
  })

  it('opens external links in a new tab', () => {
    render(<Markdown content={'[docs](https://example.com)'} />)

    const link = screen.getByRole('link', { name: 'docs' })
    expect(link).toHaveAttribute('href', 'https://example.com')
    expect(link).toHaveAttribute('target', '_blank')
    expect(link.getAttribute('rel')).toContain('noopener')
  })

  it('wraps tables so they scroll horizontally', () => {
    render(<Markdown content={'| a | b |\n|---|---|\n| 1 | 2 |'} />)

    expect(screen.getByRole('table').parentElement).toHaveClass('overflow-x-auto')
  })

  it('shows Markdown images as links instead of loading them', () => {
    const { container } = render(<Markdown content={'![diagram](https://example.com/a.png?d=secret)'} />)

    expect(container.querySelector('img')).toBeNull()
    expect(screen.getByRole('link', { name: 'diagram' })).toHaveAttribute(
      'href',
      'https://example.com/a.png?d=secret'
    )
  })

  it('does not render raw HTML from the content', () => {
    const { container } = render(<Markdown content={'<img src=x onerror="alert(1)">\n\nhello'} />)

    expect(container.querySelector('img')).toBeNull()
    expect(screen.getByText('hello')).toBeInTheDocument()
  })

  it('joins the lines of a paragraph by default, since a document may be hard-wrapped', () => {
    const { container } = render(<Markdown content={'A long sentence that\ngoes on.'} />)

    expect(container.querySelector('br')).toBeNull()
  })

  describe('with lineBreaks', () => {
    /** The HTML inside the wrapper, without the newlines between tags, which do not show. */
    function html(content: string): string {
      const { container } = render(<Markdown content={content} lineBreaks />)
      return container.firstElementChild!.innerHTML.replace(/>\n/g, '>')
    }

    it('shows each single newline as a line break', () => {
      expect(html('Which one?\nA) **Email**\r\nB) In-app\n\nPick one.')).toBe(
        '<p>Which one?<br>A) <strong>Email</strong><br>B) In-app</p><p>Pick one.</p>',
      )
    })

    it('does not double a hard break', () => {
      expect(html('One  \nTwo\\\nThree')).toBe('<p>One<br>Two<br>Three</p>')
    })

    it('breaks the lines inside a list item, and not between items', () => {
      expect(html('- One\n  more\n- Two')).toBe('<ul><li>One<br>more</li><li>Two</li></ul>')
    })

    it('leaves tables and code as they are', () => {
      expect(html('| a |\n|---|\n| 1 |')).not.toContain('<br>')
      expect(html('Run `npm\ntest`')).toBe('<p>Run <code>npm test</code></p>')
      const { container } = render(<Markdown content={'```\na\n\nb\n```'} lineBreaks />)
      expect(container.querySelector('pre')!.textContent).toBe('a\n\nb\n')
      expect(container.querySelector('br')).toBeNull()
    })
  })

  it('follows the theme by default: light text only in the dark theme', () => {
    const { container } = render(<Markdown content={'Run `npm test`\n\n```\nnpm test\n```'} />)

    expect(container.firstElementChild).toHaveClass('dark:prose-invert', 'prose-code:bg-muted')
    expect(container.querySelector('pre')).toHaveClass('bg-muted', 'text-foreground')
  })

  describe('with inverse, for a surface that is dark in the light theme and light in the dark one', () => {
    function rendered() {
      return render(<Markdown content={'Run `npm test`\n\n- one\n\n```\nnpm test\n```'} inverse />).container
    }

    it('shows light text in the light theme and dark text in the dark one', () => {
      const classes = rendered().firstElementChild!.classList

      expect(classes).toContain('not-dark:prose-invert')
      expect(classes).not.toContain('dark:prose-invert')
    })

    it("tints inline code, bullets and code blocks from the text's own colors, not the page's", () => {
      const container = rendered()

      expect(container.firstElementChild).not.toHaveClass('prose-code:bg-muted')
      expect(container.firstElementChild).toHaveClass('prose-code:bg-current/15', 'prose-li:marker:text-current')
      const pre = container.querySelector('pre')!
      expect(pre).toHaveClass('overflow-x-auto')
      expect(pre).not.toHaveClass('bg-muted')
      expect(pre).not.toHaveClass('text-foreground')
    })
  })
})
