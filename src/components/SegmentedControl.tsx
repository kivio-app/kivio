import type { ReactNode } from 'react'

export interface SegmentedOption<T extends string = string> {
  value: T
  label: ReactNode
  disabled?: boolean
  title?: string
}

export function SegmentedControl<T extends string = string>({
  value,
  options,
  onChange,
  variant = 'control',
  ariaLabel,
  role = 'tablist',
  className = '',
}: {
  value: T
  options: readonly SegmentedOption<T>[]
  onChange: (next: T) => void
  variant?: 'control' | 'pill'
  ariaLabel?: string
  role?: 'tablist' | 'group'
  className?: string
}) {
  const classes = [
    'kv-seg',
    variant === 'pill' && 'kv-seg--pill',
    className,
  ]
    .filter(Boolean)
    .join(' ')

  const isTablist = role === 'tablist'

  return (
    <div role={role} aria-label={ariaLabel} className={classes} data-tauri-drag-region="false">
      {options.map((opt) => {
        const active = opt.value === value
        return (
          <button
            key={opt.value}
            type="button"
            role={isTablist ? 'tab' : undefined}
            aria-selected={isTablist ? active : undefined}
            aria-pressed={!isTablist ? active : undefined}
            disabled={opt.disabled}
            title={opt.title}
            className={active ? 'active' : undefined}
            onClick={() => {
              if (!opt.disabled && opt.value !== value) onChange(opt.value)
            }}
          >
            {opt.label}
          </button>
        )
      })}
    </div>
  )
}
