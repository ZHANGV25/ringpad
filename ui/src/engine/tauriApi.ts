import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { DragDropEvent } from '@tauri-apps/api/webview'
import type { EngineApi, FileDropEvent, Unsubscribe } from './api'
import { normalizeAsyncUnlisten } from './api'
import type {
  AudioApp,
  CableInstall,
  ClipInfo,
  DeviceInfo,
  Meters,
  MicUser,
  PadInfo,
  PlayMode,
  Settings,
  SettingsPatch,
  ShownClip,
  ShownDevices,
  ShownPads,
  ShownPlayback,
  ShownSettings,
  ShownStatus,
  ShownTalk,
  Snapshot,
} from './types'

function command<T>(name: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(name, args)
}

function event<T>(name: string, handler: (payload: T) => void): Unsubscribe {
  return normalizeAsyncUnlisten(listen<T>(name, (eventPayload) => handler(eventPayload.payload)))
}

function dragEvent(eventPayload: DragDropEvent): FileDropEvent {
  switch (eventPayload.type) {
    case 'enter':
      return { type: 'enter', paths: eventPayload.paths, position: eventPayload.position }
    case 'over':
      return { type: 'over', position: eventPayload.position }
    case 'drop':
      return { type: 'drop', paths: eventPayload.paths, position: eventPayload.position }
    case 'leave':
      return { type: 'leave' }
    default:
      return { type: 'leave' }
  }
}

interface Order {
  page: number
  count: number
}

/**
 * Numbers the changes this page sends. The backend runs commands side by side, so they can arrive
 * the wrong way round, and it keeps the newest of each value. Nothing waits here: what waits in the
 * web view is lost when the window closes.
 */
function numbered() {
  // The backend's number for this page comes with the snapshot, and no control shows before that.
  let page = 0
  let count = 0
  return {
    next: (): Order => ({ page, count: ++count }),
    async openPage(answer: Promise<Snapshot>): Promise<Snapshot> {
      const snapshot = await answer
      page = Math.max(page, snapshot.page)
      return snapshot
    },
  }
}

const order = numbered()

export const tauriApi: EngineApi = {
  getSnapshot: () => order.openPage(command<Snapshot>('get_snapshot')),
  listDevices: () => command<DeviceInfo[]>('list_devices'),
  listAudioApps: () => command<AudioApp[]>('list_audio_apps'),
  micUsers: () => command<MicUser[]>('mic_users'),
  updateSettings: (args: { patch: SettingsPatch }) =>
    command<Settings>('update_settings', { ...args, order: order.next() }),
  grabClip: () => command<ClipInfo>('grab_clip'),
  previewClip: () => command<void>('preview_clip'),
  sendClip: () => command<void>('send_clip'),
  stopAll: () => command<void>('stop_all'),
  saveClipToPad: (args: { slot: number }) => command<PadInfo>('save_clip_to_pad', args),
  playPad: (args: { slot: number }) => command<void>('play_pad', args),
  importPad: (args: { slot: number; path: string }) => command<PadInfo>('import_pad', args),
  pickSoundFile: () => command<string | null>('pick_sound_file'),
  renamePad: (args: { slot: number; name: string }) => command<PadInfo>('rename_pad', args),
  setPadVolume: (args: { slot: number; volume: number }) =>
    command<PadInfo>('set_pad_volume', { ...args, order: order.next() }),
  setPadHotkey: (args: { slot: number; hotkey: string | null }) => command<PadInfo>('set_pad_hotkey', args),
  setPadMode: (args: { slot: number; mode: PlayMode }) => command<PadInfo>('set_pad_mode', args),
  setPadMuteMic: (args: { slot: number; muteMic: boolean }) => command<PadInfo>('set_pad_mute_mic', args),
  clearPad: (args: { slot: number }) => command<void>('clear_pad', args),
  beginKeyCapture: () => command<void>('begin_key_capture'),
  cancelKeyCapture: () => command<void>('cancel_key_capture'),
  playTestTone: () => command<void>('play_test_tone'),
  openExternal: (args: { url: string }) => command<void>('open_external', args),
  openClipsFolder: () => command<void>('open_clips_folder'),
  testTalkKeys: () => command<void>('test_talk_keys'),
  installVirtualMic: () => command<CableInstall>('install_virtual_mic'),
  onStatus: (handler: (status: ShownStatus) => void) => event('status', handler),
  onMeters: (handler: (meters: Meters) => void) => event('meters', handler),
  onLive: (handler: (payload: { peaks: number[] }) => void) => event('live', handler),
  onClip: (handler: (clip: ShownClip) => void) => event('clip', handler),
  onPads: (handler: (pads: ShownPads) => void) => event('pads', handler),
  onPlayback: (handler: (playback: ShownPlayback) => void) => event('playback', handler),
  onDevices: (handler: (devices: ShownDevices) => void) => event('devices', handler),
  onSettings: (handler: (settings: ShownSettings) => void) => event('settings', handler),
  onKeyCaptured: (handler: (payload: { key: string }) => void) => event('key-captured', handler),
  onError: (handler: (payload: { message: string }) => void) => event('error', handler),
  onTalk: (handler: (talk: ShownTalk) => void) => event('talk', handler),
  onFileDrop(handler: (eventPayload: FileDropEvent) => void): Unsubscribe {
    return normalizeAsyncUnlisten(
      getCurrentWebview().onDragDropEvent((eventPayload) => handler(dragEvent(eventPayload.payload))),
    )
  },
}
