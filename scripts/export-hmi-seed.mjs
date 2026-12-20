#!/usr/bin/env node
/**
 * 导出 hmi-studio-v2 的演示画面/场景 seed，供 demo-host 只读提供。
 *
 * 运行时不需要 Node：Node 只在打包阶段把 hmi mock-backend 的 seed 产物落成 JSON。
 * 前端页面改动后重新 `npm run build` 并重跑本脚本即可，不需要重编 Rust。
 */
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createRequire } from 'node:module'

const HERE = dirname(fileURLToPath(import.meta.url))
const arg = (name, fallback) => {
  const index = process.argv.indexOf(name)
  return index >= 0 ? process.argv[index + 1] : fallback
}

const hmiRoot = resolve(arg('--hmi-root', join(HERE, '..', '..', 'hmi-studio-v2')))
const outDir = resolve(arg('--out', join(HERE, '..', '..', 'demo-output', 'seed')))
const packageJson = join(hmiRoot, 'package.json')
// 演示包只保留真正由 simulator-v2 Lua 因果模型驱动的画面。
const DEMO_SCREENS = new Set(['plant-demo', 'solar-pv'])
const DEMO_SCENES = new Set()
const require = createRequire(packageJson)
const esbuild = require('esbuild')

const tempDir = await mkdtemp(join(tmpdir(), 'sim-demo-seed-'))
const bundle = join(tempDir, 'seed-bundle.mjs')
try {
  await esbuild.build({
    entryPoints: [join(hmiRoot, 'src/mock-backend/entry.ts')],
    bundle: true,
    format: 'esm',
    platform: 'node',
    target: 'node22',
    outfile: bundle,
    loader: { '.ts': 'ts' },
    tsconfig: join(hmiRoot, 'tsconfig.json'),
    define: { 'import.meta.env': '{}' },
    logLevel: 'warning',
  })

  const mod = await import(pathToFileURL(bundle).href + `?t=${Date.now()}`)
  const handle = mod.createSimServer({ port: 0, interval: 1000, commandAckMs: 0 })
  // createSimServer 只建 server 不 listen；启动后再 close，才能在退出前清理定时器。
  await new Promise((resolveListen, rejectListen) => {
    handle.server.once('error', rejectListen)
    handle.server.listen(0, '127.0.0.1', resolveListen)
  })

  let total = 0
  const keep = { screens: DEMO_SCREENS, scenes: DEMO_SCENES }
  for (const plural of ['screens', 'scenes']) {
    const dir = join(outDir, plural)
    await mkdir(dir, { recursive: true })
    for (const id of handle.db.family(plural).ids()) {
      if (!keep[plural].has(id)) continue
      const doc = handle.db.getDoc(plural, id)
      const target = join(dir, `${id}.json`)
      await writeFile(
        target,
        JSON.stringify({ id: doc.id, version: doc.version, doc: doc.doc }, null, 2) + '\n',
      )
      total += 1
    }
  }
  await handle.close()
  console.log(`[export-hmi-seed] ${total} resource(s) -> ${outDir}`)
} finally {
  await rm(tempDir, { recursive: true, force: true })
}
