import { Infinity as InfinityIcon } from 'lucide-react'
import { effortPalette } from './effortAppearance'
import './persistentMark.css'

/** Shared by the selected effort thumb and the composer. Only the picker is interactive. */
export function PersistentMark({ running = false }: { running?: boolean }) {
  return (
    <span className="kv-persistent-mark" style={effortPalette('persistent')} aria-hidden="true">
      <InfinityIcon size={16} strokeWidth={2.2} />
      {running && <InfinityIcon size={16} strokeWidth={2.6} className="kv-persistent-mark__orbit" />}
    </span>
  )
}
