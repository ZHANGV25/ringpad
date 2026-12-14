import type { FileDropEvent } from './api'
import type { ClipInfo, DeviceInfo, Meters, PadInfo, Playback, Settings, ShownStatus, TalkState } from './types'

export type EventName =
  | 'status'
  | 'meters'
  | 'live'
  | 'clip'
  | 'pads'
  | 'playback'
  | 'devices'
  | 'settings'
  | 'key-captured'
  | 'error'
  | 'talk'
  | 'file-drop'

export interface EventPayloads {
  status: ShownStatus
  meters: Meters
  live: { peaks: number[] }
  clip: ClipInfo
  pads: Array<PadInfo | null>
  playback: Playback
  devices: DeviceInfo[]
  settings: Settings
  'key-captured': { key: string }
  error: { message: string }
  talk: TalkState
  'file-drop': FileDropEvent
}

export type Listener<K extends EventName> = (payload: EventPayloads[K]) => void
