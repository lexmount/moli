// Only the Moli and Chromium adapters from browser-benchmark Field are needed.
// Python passes the selected binary and a reserved CDP port after the workload.
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'

async function waitForCDP(child, base) {
  await once(child, 'spawn')
  for (let i = 0; i < 180; i++) {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error('Moli stopped before the CDP endpoint became ready')
    }
    try {
      const response = await fetch(base + '/json/version', {signal: AbortSignal.timeout(500)})
      await response.text()
      if (response.ok) return
    } catch {
      // The child may still be starting.
    }
    await sleep(25)
  }
  throw new Error('Timed out waiting for the Moli CDP endpoint')
}

export async function launch(key, url, ctrl) {
  const [executablePath, port] = process.argv.slice(6)
  const viewport = {width: 1280, height: 720}
  let browser, child
  ctrl.close = async () => {
    await browser?.close().catch(() => {})
    child?.kill()
  }
  if (key === 'moli') {
    child = spawn(executablePath, ['serve', '--layout', '--resource', '--port', port],
      {stdio: ['ignore', 'inherit', 'inherit']})
    const base = 'http://127.0.0.1:' + port
    await waitForCDP(child, base)
    browser = await chromium.connectOverCDP(base, {timeout: 5000})
  } else if (key === 'chromium') {
    browser = await chromium.launch({
      executablePath, headless: true, timeout: 10000,
      args: ['--enable-gpu', '--use-angle=vulkan', '--enable-features=Vulkan',
        '--ignore-gpu-blocklist', '--disable-vulkan-surface'],
    })
  } else {
    throw new Error('Unsupported Field engine ' + key)
  }
  const page = await browser.newPage({viewport})
  ctrl.shot = () => page.screenshot({type: 'png', timeout: 3000})
  await page.goto(url, {waitUntil: 'domcontentloaded', timeout: 20000})
}
