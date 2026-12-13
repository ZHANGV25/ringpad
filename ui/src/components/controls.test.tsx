import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { IconButton, KeyChip, Segmented, Sheet, Slider, Toggle } from './controls'
import { PandaMark } from './panda/PandaMark'

/** A window with a control before and after a sheet, as the app has. */
function SheetWindow({ empty = false }: { empty?: boolean }) {
  const [open, setOpen] = useState(false)
  const [openable, setOpenable] = useState(true)
  return (
    <>
      <div>
        <button type="button">Pad</button>
        {openable ? (
          <button type="button" onClick={() => setOpen(true)}>
            Open
          </button>
        ) : null}
      </div>
      {open ? (
        <Sheet title="Options" onClose={() => setOpen(false)}>
          {empty ? (
            <p>Body</p>
          ) : (
            <>
              <button type="button" disabled>
                Off
              </button>
              <input type="text" aria-label="Name" />
              <button type="button" onClick={() => setOpenable(false)}>
                Remove
              </button>
              <button type="button" onClick={() => setOpen(false)}>
                Done
              </button>
            </>
          )}
        </Sheet>
      ) : null}
      <button type="button">After</button>
    </>
  )
}

const openSheet = () => {
  const opener = screen.getByRole('button', { name: 'Open' })
  opener.focus()
  fireEvent.click(opener)
  return opener
}

const pressTab = (shiftKey = false) => fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Tab', shiftKey })

describe('controls', () => {
  it('Segmented moves with arrows and wraps around', () => {
    const onChange = vi.fn()
    render(<Segmented label="Pick" options={['a', 'b', 'c'] as const} value="a" labels={{ a: 'A', b: 'B', c: 'C' }} onChange={onChange} />)
    const list = screen.getByRole('tablist', { name: 'Pick' })
    expect(list.className).toBe('segmented')
    fireEvent.keyDown(list, { key: 'ArrowLeft' })
    fireEvent.keyDown(list, { key: 'ArrowRight' })
    fireEvent.keyDown(list, { key: 'Home' })
    expect(onChange.mock.calls).toEqual([['c'], ['b']])
    expect(screen.getByRole('tab', { name: 'A' }).tabIndex).toBe(0)
    expect(screen.getByRole('tab', { name: 'B' }).tabIndex).toBe(-1)
  })

  it('Segmented moves focus with the choice', () => {
    const onChange = vi.fn()
    render(<Segmented label="Pick" options={['a', 'b', 'c'] as const} value="a" labels={{ a: 'A', b: 'B', c: 'C' }} onChange={onChange} />)
    const first = screen.getByRole('tab', { name: 'A' })
    first.focus()
    fireEvent.keyDown(first, { key: 'ArrowRight' })
    expect(onChange).toHaveBeenCalledWith('b')
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'B' }))
    fireEvent.keyDown(first, { key: 'ArrowLeft' })
    expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'C' }))
  })

  it('Slider shows percent or a suffix', () => {
    const onChange = vi.fn()
    const { rerender } = render(<Slider label="Level" value={0.42} min={0} max={1} step={0.01} percent onChange={onChange} />)
    expect(screen.getByText('42%')).toBeTruthy()
    fireEvent.change(screen.getByRole('slider', { name: 'Level' }), { target: { value: '0.5' } })
    expect(onChange).toHaveBeenCalledWith(0.5)
    rerender(<Slider label="Level" value={7} min={7} max={7} step={1} suffix=" s" onChange={onChange} />)
    expect(screen.getByText('7 s')).toBeTruthy()
  })

  it('KeyChip shows a key, none, or a capture prompt', () => {
    const { rerender } = render(<KeyChip name="mouse4" />)
    expect(screen.getByText('Mouse 4 (lower side)').className).toBe('key-chip ')
    rerender(<KeyChip name={null} />)
    expect(screen.getByText('None').className).toContain('faint')
    rerender(<KeyChip name="f1" capturing />)
    expect(screen.getByText('Press a key').className).toContain('capturing')
  })

  it('Toggle reports the new state', () => {
    const onChange = vi.fn()
    render(<Toggle checked={false} label="Loud" onChange={onChange} />)
    fireEvent.click(screen.getByRole('switch', { name: 'Loud' }))
    expect(onChange).toHaveBeenCalledWith(true)
  })

  it('IconButton exposes its label and pressed state', () => {
    const onClick = vi.fn()
    render(
      <IconButton label="Mute" pressed onClick={onClick}>
        <PandaMark />
      </IconButton>,
    )
    const button = screen.getByRole('button', { name: 'Mute' })
    expect(button.getAttribute('aria-pressed')).toBe('true')
    fireEvent.click(button)
    expect(onClick).toHaveBeenCalledOnce()
  })

  it('Sheet closes on Escape only', () => {
    const onClose = vi.fn()
    const { unmount } = render(
      <Sheet title="Options" onClose={onClose}>
        <p>Body</p>
      </Sheet>,
    )
    expect(screen.getByRole('dialog', { name: 'Options' })).toBeTruthy()
    fireEvent.keyDown(window, { key: 'Enter' })
    expect(onClose).not.toHaveBeenCalled()
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledOnce()
    unmount()
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledOnce()
  })

  it('Sheet takes focus when it opens and gives it back when it closes', () => {
    render(<SheetWindow />)
    const opener = openSheet()
    expect(screen.getByRole('dialog', { name: 'Options' }).getAttribute('aria-modal')).toBe('true')
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Name' }))
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(document.activeElement).toBe(opener)
  })

  it('Sheet gives focus to a neighbour when its opener is gone', () => {
    render(<SheetWindow />)
    openSheet()
    fireEvent.click(screen.getByRole('button', { name: 'Remove' }))
    fireEvent.click(screen.getByRole('button', { name: 'Done' }))
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Pad' }))
  })

  it('Sheet keeps Tab inside', () => {
    render(<SheetWindow />)
    openSheet()
    const first = screen.getByRole('textbox', { name: 'Name' })
    const last = screen.getByRole('button', { name: 'Done' })
    pressTab(true)
    expect(document.activeElement).toBe(last)
    pressTab()
    expect(document.activeElement).toBe(first)
    // In the middle the browser moves focus itself.
    expect(pressTab()).toBe(true)
  })

  it('Sheet takes focus back when it lands behind it', () => {
    render(<SheetWindow />)
    openSheet()
    screen.getByRole('button', { name: 'After' }).focus()
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Name' }))
  })

  it('Sheet without controls holds focus itself', () => {
    render(<SheetWindow empty />)
    openSheet()
    const sheet = screen.getByRole('dialog', { name: 'Options' })
    expect(document.activeElement).toBe(sheet)
    expect(pressTab()).toBe(false)
    expect(document.activeElement).toBe(sheet)
  })

  it('Sheet backdrop closes on click but is not a Tab stop', () => {
    const onClose = vi.fn()
    render(
      <Sheet title="Options" onClose={onClose}>
        <p>Body</p>
      </Sheet>,
    )
    const backdrop = screen.getByRole('button', { name: 'Close' })
    // It covers the whole window, so its focus ring would be drawn off screen.
    expect(backdrop.tabIndex).toBe(-1)
    fireEvent.click(backdrop)
    expect(onClose).toHaveBeenCalledOnce()
  })
})
