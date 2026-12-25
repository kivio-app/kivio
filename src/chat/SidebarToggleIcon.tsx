import { useId } from 'react'

/** 左右侧栏共用轮廓，内部隔线和色块预示面板的开合方向。 */
export function SidebarToggleIcon({ side, open }: { side: 'left' | 'right'; open: boolean }) {
  const clipId = useId()
  return (
    <svg width={15} height={15} viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <defs>
        <clipPath id={clipId}><rect x="2" y="2" width="12" height="12" rx="2.5" /></clipPath>
      </defs>
      <g transform={side === 'right' ? 'translate(16 0) scale(-1 1)' : undefined}>
        <g clipPath={`url(#${clipId})`}>
          <path
            d="M2 2h3.5v12H2Z"
            fill="currentColor"
            data-open={open ? 'true' : 'false'}
            className="kv-sidebar-toggle-fill"
          />
        </g>
        <rect x="2" y="2" width="12" height="12" rx="2.5" stroke="currentColor" strokeWidth="1.25" />
        <path
          d="M5.5 2.5v11"
          stroke="currentColor"
          strokeWidth="1.25"
          strokeLinecap="round"
          data-open={open ? 'true' : 'false'}
          className="kv-sidebar-toggle-divider"
        />
      </g>
    </svg>
  )
}
