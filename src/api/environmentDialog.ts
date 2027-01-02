import * as dialog from '@tauri-apps/plugin-dialog'
import { canUseHostDialogs } from './environmentIpc'
import { environmentView } from './environmentView'

// A path chosen on the desktop is meaningful only on that host. Remote Web
// uses its own dialog adapter. Discard a late selection after a device switch.
export const open: typeof dialog.open = async options => {
  if (!canUseHostDialogs()) return null
  const view = environmentView()
  const result = await dialog.open(options)
  return view === environmentView() ? result : null
}

/**
 * Picks files from the local desktop machine so the caller can read and upload
 * their bytes to the currently viewed remote environment.
 */
export async function openLocalFilesForTransfer<T extends dialog.OpenDialogOptions>(
  options?: T,
): Promise<dialog.OpenDialogReturn<T>> {
  const view = environmentView()
  const result = await dialog.open({ ...options, directory: false } as T)
  return (view === environmentView() ? result : null) as dialog.OpenDialogReturn<T>
}

export const save: typeof dialog.save = async options => {
  if (!canUseHostDialogs()) return null
  const view = environmentView()
  const result = await dialog.save(options)
  return view === environmentView() ? result : null
}

/**
 * Picks a destination path on the local desktop machine for saving downloaded
 * files/images (works even while viewing a remote environment).
 */
export const saveLocalFileForDownload: typeof dialog.save = async options => {
  const view = environmentView()
  const result = await dialog.save(options)
  return view === environmentView() ? result : null
}

export const confirm: typeof dialog.confirm = async (...args) => {
  if (!canUseHostDialogs()) return false
  const view = environmentView()
  return await dialog.confirm(...args) && view === environmentView()
}
