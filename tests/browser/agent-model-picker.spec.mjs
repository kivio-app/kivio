import { expect, test } from '@playwright/test'

test('opening the titlebar picker keeps the pane still and its models reachable after resize', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 400 })
  await page.goto('/scripts/fixtures/agent-model-picker.html')
  const trigger = page.getByRole('button', { name: /Kivio Agent/ })
  const dialog = page.getByRole('dialog')
  await trigger.waitFor()
  const before = await trigger.boundingBox()
  await trigger.click()
  await expect(dialog.getByRole('textbox')).toBeFocused()
  const after = await trigger.boundingBox()
  expect(after.y).toBe(before.y)
  expect(after.x).toBe(before.x)

  for (const size of [{ width: 640, height: 400 }, { width: 760, height: 450 }]) {
    await page.setViewportSize(size)
    await expect.poll(async () => {
      const menu = await dialog.boundingBox()
      const button = await trigger.boundingBox()
      return menu.x >= 0 && menu.y >= button.y + button.height
        && menu.x + menu.width <= size.width && menu.y + menu.height <= size.height
    }).toBe(true)
  }
  const search = dialog.getByRole('textbox')
  await search.fill('kimi-k3')
  await dialog.getByRole('button', { name: /kimi.k3/i }).first().click()
  await expect(dialog).toBeHidden()
  await expect(trigger).toHaveAccessibleName(/kimi.k3/i)
  await trigger.click()
  const current = dialog.locator('[aria-current=true]').first()
  await expect(current).toBeInViewport({ ratio: 1 })
  await current.click()
  await expect(dialog).toBeHidden()
})

test('the device and model stay identifiable when opening a side panel', async ({ page }) => {
  await page.goto('/scripts/fixtures/agent-model-picker.html?device=Win-11')
  const trigger = page.getByRole('button', { name: /Win-11/ })
  const device = page.locator('.chat-execution-device')
  const model = page.locator('.chat-model-selector-label')
  await expect(device).toHaveAccessibleName('Win-11')
  await expect(model).toContainText('qwen')
  for (const width of [521, 520, 481, 480, 440, 400]) {
    // The fixture's fixed sidebar takes 240 pixels.
    await page.setViewportSize({ width: width + 240, height: 700 })
    for (const el of [device, model]) {
      await expect(el).toBeInViewport({ ratio: 1 })
    }
    expect((await model.boundingBox()).width).toBeGreaterThan(30)
  }
  await trigger.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByTestId('agent-picker-device-emblem')).toHaveAccessibleName('Win-11')
})

test('searches and switches to a different Key for the same model in wide and narrow windows', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/scripts/fixtures/agent-model-picker.html?theme=dark')
  const trigger = page.getByRole('button', { name: /Kivio Agent/ })
  const picker = page.getByRole('dialog')
  await trigger.click()
  await expect(picker.locator('[aria-current=true]')).toHaveAccessibleName(/qwen3\.8-flash-next.+\(Key 1\)$/i)
  const provider = picker.getByRole('group', { name: 'Loki qwen' })
  await expect(provider.getByRole('button', { name: /^qwen3\.8-flash-next.+\(Key 2\)$/i })).toBeVisible()
  await expect(provider.getByRole('group')).toHaveCount(0)
  const pane = await picker.locator('.kv-agent-picker__pane').boundingBox()
  expect(pane.width).toBeGreaterThanOrEqual(340)
  expect(pane.width).toBeLessThanOrEqual(400)

  await page.setViewportSize({ width: 360, height: 410 })
  await page.addStyleTag({ content: 'html { font-size: 20px; }' })
  await expect.poll(async () => {
    const bounds = await picker.boundingBox()
    return bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 360 && bounds.y + bounds.height <= 410
  }).toBe(true)

  const search = picker.getByRole('textbox')
  await search.fill('Loki Key2 qwen3.8-flash-next')
  const alternate = picker.getByRole('button', { name: /^qwen3\.8-flash-next.+\(Key 2\)$/i })
  await expect(picker.getByRole('button', { name: /^qwen3\.8-flash-next.+\(Key 1\)$/i })).toHaveCount(0)
  await expect(alternate).toHaveCSS('font-size', '16.25px')
  await expect(alternate.getByText('(Key 2)', { exact: true })).toBeInViewport({ ratio: 1 })
  await search.press('ArrowDown')
  await expect(alternate).toBeFocused()
  await alternate.press('Enter')
  await expect(picker).toBeHidden()
  await expect(trigger).toBeFocused()
  await expect(trigger).toHaveAccessibleName(/qwen3\.8-flash-next.+\(Key 2\)/i)
  await trigger.press('Enter')
  const current = picker.locator('[aria-current=true]')
  await expect(current).toHaveAccessibleName(/qwen3\.8-flash-next.+\(Key 2\)$/i)
  await expect(current).toBeInViewport({ ratio: 1 })
})

test('fits a short model list while keeping both built-in agents reachable', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/scripts/fixtures/agent-model-picker.html?catalog=short')
  await page.getByRole('button', { name: /Kivio Agent/ }).click()
  const picker = page.getByRole('dialog')
  await expect(picker.locator('[aria-current=true]')).toBeVisible()
  const rail = picker.getByRole('radiogroup')
  await expect(rail.getByRole('radio', { name: 'Kivio Chat' })).toBeInViewport({ ratio: 1 })
  await expect.poll(async () => (await picker.boundingBox()).height).toBeLessThan(250)
})
