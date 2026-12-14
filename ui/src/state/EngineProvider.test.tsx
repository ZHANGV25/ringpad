import { act, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { FakeEngineApi } from '../engine/fakeApi'
import type { Snapshot } from '../engine/types'
import { EngineProvider, useEngine } from './EngineProvider'

function Status() {
  const { loaded, status } = useEngine().state
  return <p>{loaded ? status.kind : 'loading'}</p>
}

/** The window asks for a snapshot, and the test decides when the answer gets there. */
async function openWindow() {
  const api = new FakeEngineApi({ startTimers: false })
  const read = await api.getSnapshot()
  let answer: (snapshot: Snapshot) => void = () => undefined
  vi.spyOn(api, 'getSnapshot').mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
  render(
    <EngineProvider api={api}>
      <Status />
    </EngineProvider>,
  )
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
