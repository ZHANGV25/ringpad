import AxeBuilder from '@axe-core/playwright'
import type { Locator, Page } from '@playwright/test'
import { expect, test } from './fixtures'
import { fillPads, openMainWindow, openPadSheet, padKey, settleFades } from './app'
import { enginePads, pressKey } from './fake'

const footer = (page: Page): Locator => page.locator('.footer')
const micSwitch = (sheet: Locator): Locator => sheet.getByRole('switch', { name: /Mute my mic while this pad plays/ })

/** Pad 1 repeats until pressed again and mutes the mic, set up by hand in its sheet. */
async function makeMutingLoop(page: Page): Promise<void> {
  const sheet = await openPadSheet(page, 0)
  await sheet.getByRole('tab', { name: 'Loop' }).click()
  await micSwitch(sheet).click()
  await expect(micSwitch(sheet)).toBeChecked()
  await sheet.getByRole('button', { name: 'Done' }).click()
  await expect(sheet).toHaveCount(0)
}

test.describe('mute my mic while a pad plays', () => {
  test.beforeEach(async ({ page }) => {
    await openMainWindow(page)
    await fillPads(page, 2)
  })

  test('is off for a new pad, and the sheet with it still fits the window', async ({ page }) => {
    const sheet = await openPadSheet(page, 0)
    await expect(micSwitch(sheet)).not.toBeChecked()
    await micSwitch(sheet).click()
    await expect.poll(async () => (await enginePads(page)).slice(0, 2).map((pad) => pad?.muteMic)).toEqual([true, false])
    const box = await sheet.boundingBox()
    expect(box && box.y >= 0 && box.y + box.height <= 680).toBe(true)
    expect(await sheet.evaluate((element) => element.scrollHeight <= element.clientHeight)).toBe(true)
  })

  test('the footer says Mic muted while the pad plays, without moving anything', async ({ page }) => {
    await makeMutingLoop(page)
    const before = await footer(page).boundingBox()
    await pressKey(page, 'f1')
    await expect(footer(page).getByText('Mic muted')).toBeVisible()
    expect(await footer(page).boundingBox()).toEqual(before)
    await settleFades(page)
    const results = await new AxeBuilder({ page }).include('.footer').withRules(['color-contrast']).analyze()
    expect(results.violations).toEqual([])
    await pressKey(page, 'f1')
    await expect(footer(page).getByText('Mic muted')).toHaveCount(0)
  })

  test('Stop, and turning the switch off, both bring the mic back', async ({ page }) => {
    await makeMutingLoop(page)
    await pressKey(page, 'f1')
    await expect(footer(page).getByText('Mic muted')).toBeVisible()
    await pressKey(page, 'f9')
    await expect(footer(page).getByText('Mic muted')).toHaveCount(0)

    await pressKey(page, 'f1')
    await expect(footer(page).getByText('Mic muted')).toBeVisible()
    const sheet = await openPadSheet(page, 0)
    await micSwitch(sheet).click()
    await expect(footer(page).getByText('Mic muted')).toHaveCount(0)
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
  })
})

test.describe('a Restart pad that is taken away while it plays', () => {
  test.beforeEach(async ({ page }) => {
    await openMainWindow(page)
    await fillPads(page, 2)
    const sheet = await openPadSheet(page, 0)
    await micSwitch(sheet).click()
    await sheet.getByRole('button', { name: 'Done' }).click()
    await pressKey(page, 'f1')
    await expect(padKey(page, 0)).toHaveClass(/\bplaying\b/)
    await expect(footer(page).getByText('Mic muted')).toBeVisible()
  })

  test('stops and gives the mic back when its mode is changed', async ({ page }) => {
    const sheet = await openPadSheet(page, 0)
    await sheet.getByRole('tab', { name: 'Overlap' }).click()
    await expect(footer(page).getByText('Mic muted')).toHaveCount(0)
    await expect(padKey(page, 0)).not.toHaveClass(/\bplaying\b/)
  })

  test('stops and gives the mic back when it is cleared', async ({ page }) => {
    const sheet = await openPadSheet(page, 0)
    await sheet.getByRole('button', { name: 'Clear pad' }).click()
    await sheet.getByRole('button', { name: 'Clear', exact: true }).click()
    await expect(sheet).toHaveCount(0)
    await expect(footer(page).getByText('Mic muted')).toHaveCount(0)
    expect((await enginePads(page))[0]).toBeNull()
  })
})

test.describe('in the smallest window', () => {
  test.use({ viewport: { width: 340, height: 520 } })

  test('every control of the sheet can be reached', async ({ page }) => {
    await openMainWindow(page)
    await fillPads(page, 1)
    const sheet = await openPadSheet(page, 0)
    for (const control of [micSwitch(sheet), sheet.getByRole('button', { name: 'Done' }), sheet.getByRole('textbox', { name: 'Name' })]) {
      await control.scrollIntoViewIfNeeded()
      await expect(control).toBeInViewport({ ratio: 1 })
    }
  })
})
