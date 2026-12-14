import AxeBuilder from '@axe-core/playwright'
import type { Locator, Page } from '@playwright/test'
import { expect, test } from './fixtures'
import { fillPads, mainWindow, openMainWindow, openPadSheet, padKey, settleFades } from './app'
import { enginePads, pressKey } from './fake'
import { measureContrast } from './contrast'

const modes = (sheet: Locator) => sheet.getByRole('tablist', { name: 'Play mode' })

async function setMode(page: Page, slot: number, mode: 'Restart' | 'Overlap' | 'Stop' | 'Loop'): Promise<void> {
  const sheet = await openPadSheet(page, slot)
  await modes(sheet).getByRole('tab', { name: mode }).click()
  await expect(modes(sheet).getByRole('tab', { name: mode })).toHaveAttribute('aria-selected', 'true')
  await sheet.getByRole('button', { name: 'Done' }).click()
  await expect(sheet).toHaveCount(0)
}

test.describe('play modes', () => {
  test.beforeEach(async ({ page }) => {
    await openMainWindow(page)
    await fillPads(page, 3)
  })

  test('a pad starts on Restart, and the sheet says what each mode does', async ({ page }) => {
    const sheet = await openPadSheet(page, 0)
    await expect(modes(sheet).getByRole('tab')).toHaveText(['Restart', 'Overlap', 'Stop', 'Loop'])
    await expect(modes(sheet).getByRole('tab', { name: 'Restart' })).toHaveAttribute('aria-selected', 'true')
    await expect(sheet.getByText('Plays alone and cuts other sounds. Press again to start over.')).toBeVisible()
    await modes(sheet).getByRole('tab', { name: 'Overlap' }).click()
    await expect(sheet.getByText('Plays over other sounds. Press again to add another.')).toBeVisible()
    await modes(sheet).getByRole('tab', { name: 'Stop' }).click()
    await expect(sheet.getByText('Plays over other sounds. Press again to stop it.')).toBeVisible()
    await modes(sheet).getByRole('tab', { name: 'Loop' }).click()
    await expect(sheet.getByText('Repeats over other sounds until you press again.')).toBeVisible()
    await expect.poll(async () => (await enginePads(page))[0]?.mode).toBe('loop')
    // The whole sheet still fits the window.
    const box = await sheet.boundingBox()
    expect(box && box.y >= 0 && box.y + box.height <= 680).toBe(true)
  })

  test('with Restart one pad cuts the other, as before', async ({ page }) => {
    await pressKey(page, 'f1')
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
    await pressKey(page, 'f2')
    await expect(padKey(page, 1)).toHaveClass(/\bplaying\b/)
    await expect(padKey(page, 0)).not.toHaveClass(/\bplaying\b/)
  })

  test('two Overlap pads play at the same time and are marked on the pad', async ({ page }) => {
    await setMode(page, 0, 'Overlap')
    await setMode(page, 1, 'Overlap')
    await expect(padKey(page, 0).locator('.pad-mode')).toHaveText('Overlap')
    await expect(padKey(page, 2).locator('.pad-mode')).toHaveCount(0)
    await pressKey(page, 'f1')
    await pressKey(page, 'f2')
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
    await expect(padKey(page, 1)).toHaveClass(/\bplaying\b/)
  })

  test('a Loop pad plays until it is pressed again', async ({ page }) => {
    const pads = mainWindow(page).pads
    await setMode(page, 2, 'Loop')
    await pads.getByRole('button', { name: 'Play Pad 3' }).click()
    const stop = pads.getByRole('button', { name: 'Stop Pad 3' })
    await expect(stop).toBeVisible()
    await expect(padKey(page, 2)).toHaveClass(/\bplaying\b/)
    await stop.click()
    await expect(pads.getByRole('button', { name: 'Play Pad 3' })).toBeVisible()
    await expect(padKey(page, 2)).not.toHaveClass(/\bplaying\b/)
  })

  test('the volume slider works on a pad that is playing, and leaves it playing', async ({ page }) => {
    await setMode(page, 0, 'Loop')
    await pressKey(page, 'f1')
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
    const sheet = await openPadSheet(page, 0)
    const volume = sheet.getByRole('slider', { name: 'Volume' })
    await volume.focus()
    await page.keyboard.press('Home')
    await expect.poll(async () => (await enginePads(page))[0]?.volume).toBe(0)
    await page.keyboard.press('End')
    await expect.poll(async () => (await enginePads(page))[0]?.volume).toBe(1)
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
  })

  test('a Stop pad stops on the second press of its key', async ({ page }) => {
    await setMode(page, 0, 'Stop')
    await pressKey(page, 'f1')
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
    await pressKey(page, 'f1')
    await expect(padKey(page, 0)).not.toHaveClass(/\bplaying\b/)
  })

  test('the mode marks on the pads are readable', async ({ page }) => {
    await setMode(page, 0, 'Overlap')
    await setMode(page, 1, 'Stop')
    await setMode(page, 2, 'Loop')
    await page.mouse.move(0, 0)
    await settleFades(page)
    const results = await new AxeBuilder({ page }).withRules(['color-contrast']).analyze()
    expect(results.violations).toEqual([])
    const marks = await measureContrast(page, [0, 1, 2].map((slot) => `[data-slot="${slot}"] .pad-mode`))
    expect(marks).toHaveLength(3)
    expect(marks.filter((item) => item.ratio < item.needed)).toEqual([])
  })
})