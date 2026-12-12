import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { cn } from '@/lib/utils'

interface MarkdownProps {
  content: string
  className?: string
}

/**
 * Element overrides so agent-written Markdown fits the app's theme. Wide
 * tables and long code lines scroll inside their own box instead of
 * stretching the container (the spec drawer is narrow).
 */
const components: Components = {
  a: ({ node: _node, ...props }) => (
    <a {...props} target="_blank" rel="noopener noreferrer" />
  ),
  // An image in agent output would make the browser fetch its URL as soon as
  // the spec is shown, which could leak data to that host. Show a link instead.
  img: ({ src, alt }) =>
    typeof src === 'string' && src ? (
      <a href={src} target="_blank" rel="noopener noreferrer">
        {alt || src}
      </a>
    ) : (
      <span>{alt}</span>
    ),
  table: ({ node: _node, ...props }) => (
    <div className="overflow-x-auto">
      <table {...props} />
    </div>
  ),
  pre: ({ node: _node, className, ...props }) => (
    <pre
      {...props}
      className={cn(
        'overflow-x-auto rounded-md border bg-muted text-foreground',
        className
      )}
    />
  ),
}

/**
 * Renders Markdown (GitHub flavored: tables, task lists, strikethrough).
 * Safe for agent output: raw HTML is not rendered and react-markdown drops
 * unsafe URLs such as `javascript:` links.
 */
export function Markdown({ content, className }: MarkdownProps) {
  return (
    <div
      className={cn(
        'prose prose-sm dark:prose-invert max-w-none',
        // Inline code as a tinted chip, without typography's added backticks.
        'prose-code:rounded prose-code:bg-muted prose-code:px-1.5 prose-code:py-0.5 prose-code:font-normal',
        'prose-code:before:content-none prose-code:after:content-none',
        // Code inside a block must not get the chip.
        '[&_pre_code]:bg-transparent [&_pre_code]:p-0',
        className
      )}
    >
      <ReactMarkdown remarkPlugins={[remarkGfm]} components={components}>
        {content}
      </ReactMarkdown>
    </div>
  )
}
