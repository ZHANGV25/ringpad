import { act, render, screen } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { FakeEngineApi } from '../engine/fakeApi'
import { DEFAULT_HOTKEYS, type Snapshot } from '../engine/types'
import { EngineProvider, useEngine } from './EngineProvider'

type FakeOptions = ConstructorParameters<typeof FakeEngineApi>[0]

function Status() {
  const { loaded, status } = useEngine().state
  return <p>{loaded ? status.kind : 'loading'}</p>
}

function Talk() {
  const { loaded, talk } = useEngine().state
  if (!loaded) return <p>loading</p>
  return <p>{talk.micOpen ? 'mic on' : 'mic off'}</p>
}

function Clip() {
  const { loaded, clip } = useEngine().state
  if (!loaded) return <p>loading</p>
  return <p>{clip ? `clip of ${clip.seconds} s` : 'no clip'}</p>
}

function Board() {
  const { loaded, settings, pads, playback } = useEngine().state
  if (!loaded || !settings) return <p>loading</p>
  return (
    <>
      <p>{`grab ${settings.grabSeconds} s`}</p>
      <p>{`pad 1: ${pads[0]?.name ?? 'empty'}`}</p>
      <p>{playback.saveArmed ? 'save armed' : 'save off'}</p>
    </>
  )
}

/** The window asks for a snapshot, and the test decides when the answer gets there. */
async function openWindow(shows: ReactNode = <Status />, options: FakeOptions = {}) {
  const api = new FakeEngineApi({ ...options, startTimers: false })
  const read = await api.getSnapshot()
  let answer: (snapshot: Snapshot) => void = () => undefined
  vi.spyOn(api, 'getSnapshot').mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
  render(<EngineProvider api={api}>{shows}</EngineProvider>)
  return { api, arrive: (snapshot: Snapshot = read) => act(async () => answer(snapshot)) }
}

describe('the status in the window', () => {
  it('stays the newest one when the snapshot was read before it and arrives after it', async () => {
    const { api, arrive } = await openWindow()
    act(() => api.simulateStatus({ kind: 'stopped', reason: 'Audio stopped unexpectedly' }))
    await arrive()
    expect(screen.getByText('stopped')).toBeTruthy()
    act(() => api.simulateStatus({ kind: 'running', sourceLabel: 'your headphones' }))
    expect(screen.getByText('running')).toBeTruthy()
  })

  it('comes from the snapshot when that is the newer one', async () => {
    const { api, arrive } = await openWindow()
    act(() => api.simulateStatus({ kind: 'stopped', reason: 'Audio stopped unexpectedly' }))
    act(() => api.simulateStatus({ kind: 'running', sourceLabel: 'your headphones' }))
    await arrive(await api.getSnapshot())
    expect(screen.getByText('running')).toBeTruthy()
  })
})

describe('the talk state in the window', () => {
  const pushToTalk: FakeOptions = { settings: { micMode: 'pushToTalk', hotkeys: { ...DEFAULT_HOTKEYS, talk: 'f10' } } }

  it('stays the newest one when the snapshot was read before it and arrives after it', async () => {
    const { api, arrive } = await openWindow(<Talk />, pushToTalk)
    act(() => api.simulateKeyDown('f10'))
    await arrive()
    expect(screen.getByText('mic on')).toBeTruthy()
  })

  it('comes from the snapshot when that is the newer one', async () => {
    const { api, arrive } = await openWindow(<Talk />, pushToTalk)
    act(() => api.simulateKeyDown('f10'))
    await arrive(await api.getSnapshot())
    expect(screen.getByText('mic on')).toBeTruthy()
    act(() => api.simulateKeyUp('f10'))
    expect(screen.getByText('mic off')).toBeTruthy()
  })
})

describe('the clip in the window', () => {
  it('stays the newest one when the snapshot was read before it and arrives after it', async () => {
    const { api, arrive } = await openWindow(<Clip />)
    await act(async () => void (await api.grabClip()))
    await arrive()
    expect(screen.getByText('clip of 5 s')).toBeTruthy()
  })

  it('comes from the snapshot when that is the newer one', async () => {
    const { api, arrive } = await openWindow(<Clip />)
    await act(async () => void (await api.grabClip()))
    await arrive(await api.getSnapshot())
    expect(screen.getByText('clip of 5 s')).toBeTruthy()
    await act(async () => {
      await api.updateSettings({ patch: { grabSeconds: 9 } })
      await api.grabClip()
    })
    expect(screen.getByText('clip of 9 s')).toBeTruthy()
  })
})

describe('settings, pads and playback in the window', () => {
  /** A change made while the window opens, so its event gets there before the snapshot. */
  async function change(api: FakeEngineApi) {
    await act(async () => {
      await api.updateSettings({ patch: { grabSeconds: 9 } })
      await api.importPad({ slot: 0, path: 'C:/Sounds/Horn.mp3' })
      api.armSave()
    })
  }

  function showsTheChange() {
    expect(screen.getByText('grab 9 s')).toBeTruthy()
    expect(screen.getByText('pad 1: Horn')).toBeTruthy()
    expect(screen.getByText('save armed')).toBeTruthy()
  }

  it('stay the newest ones when the snapshot was read before them and arrives after them', async () => {
    const { api, arrive } = await openWindow(<Board />)
    await change(api)
    await arrive()
    showsTheChange()
  })

  it('come from the snapshot when that is the newer one', async () => {
    const { api, arrive } = await openWindow(<Board />)
    await change(api)
    await arrive(await api.getSnapshot())
    showsTheChange()
    await act(async () => api.updateSettings({ patch: { grabSeconds: 4 } }))
    expect(screen.getByText('grab 4 s')).toBeTruthy()
  })
})
