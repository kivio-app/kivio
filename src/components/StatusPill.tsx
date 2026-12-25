import type { HTMLAttributes, ReactNode } from 'react'

export type StatusTone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger' | 'info'

export function StatusDot({
  tone = 'neutral',
  className = '',
}: {
  tone?: StatusTone
  className?: string
}) {
  return (
    <span
      aria-hidden="true"
      data-tone={tone}
      className={`kv-status-dot ${className}`.trim()}
    />
  )
}

export function StatusPill({
  tone = 'neutral',
  size = 'md',
  dot = false,
  className = '',
  children,
  ...props
}: {
  tone?: StatusTone
  size?: 'sm' | 'md'
  dot?: boolean
  children: ReactNode
} & HTMLAttributes<HTMLSpanElement>) {
  const classes = [
    'kv-status-pill',
    size === 'sm' && 'kv-status-pill--sm',
    className,
  ]
    .filter(Boolean)
    .join(' ')

  return (
    <span data-tone={tone} className={classes} {...props}>
      {dot && <StatusDot tone={tone} />}
      {children}
    </span>
  )
}

export function StatusBanner({
  tone = 'neutral',
  flush = false,
  icon,
  action,
  className = '',
  children,
  ...props
}: {
  tone?: StatusTone
  flush?: boolean
  icon?: ReactNode
  action?: ReactNode
  children: ReactNode
} & HTMLAttributes<HTMLDivElement>) {
  const classes = [
    'kv-status-banner',
    flush && 'kv-status-banner--flush',
    className,
  ]
    .filter(Boolean)
    .join(' ')

  return (
    <div data-tone={tone} className={classes} {...props}>
      {icon && <span className="shrink-0">{icon}</span>}
      <div className="min-w-0 flex-1">{children}</div>
      {action && <div className="shrink-0">{action}</div>}
    </div>
  )
}
