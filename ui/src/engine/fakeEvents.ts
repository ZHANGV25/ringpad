import type { FileDropEvent } from './api'
import type { Meters, ShownClip, ShownDevices, ShownPads, ShownPlayback, ShownSettings, ShownStatus, ShownTalk } from './types'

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
  clip: ShownClip
  pads: ShownPads
  playback: ShownPlayback
  devices: ShownDevices
  settings: ShownSettings
  'key-captured': { key: string }
  error: { message: string }
  talk: ShownTalk
  'file-drop': FileDropEvent
}

export type Listener<K extends EventName> = (payload: EventPayloads[K]) => void
