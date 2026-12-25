import { describe, expect, it } from 'vitest'
import { render, screen } from '@testing-library/react'
import { StatusBanner, StatusPill } from './StatusPill'

describe('StatusPill & StatusBanner', () => {
  it('renders StatusPill with semantic tone and compact size', () => {
    render(<StatusPill tone="warning" size="sm">Needs you</StatusPill>)
    const pill = screen.getByText('Needs you')
    expect(pill).toHaveAttribute('data-tone', 'warning')
    expect(pill).toHaveClass('kv-status-pill', 'kv-status-pill--sm')
  })

  it('renders StatusBanner with icon, content, action, compact size, and flush modifier', () => {
    render(
      <StatusBanner
        tone="warning"
        size="sm"
        flush
        role="alert"
        icon={<span data-testid="banner-icon">!</span>}
        action={<button type="button">Dismiss</button>}
      >
        Version mismatch
      </StatusBanner>,
    )
    const alert = screen.getByRole('alert')
    expect(alert).toHaveAttribute('data-tone', 'warning')
    expect(alert).toHaveClass('kv-status-banner', 'kv-status-banner--sm', 'kv-status-banner--flush')
    expect(screen.getByTestId('banner-icon')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Dismiss' })).toBeInTheDocument()
  })
})
