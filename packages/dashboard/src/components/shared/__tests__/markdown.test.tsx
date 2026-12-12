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
})
