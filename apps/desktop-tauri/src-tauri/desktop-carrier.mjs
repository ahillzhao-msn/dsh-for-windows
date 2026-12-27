// DeepSeek Harness desktop-profile carrier for the Tauri shell.
// Boots the same reserved `desktop` profile the Electron Desktop owns, from the
// same DSH_HOME, using the official DSH runtime; only the Electron shell is replaced.
import { createRequire } from 'node:module'
import { pathToFileURL } from 'node:url'
import { createServer } from 'node:net'
import { delimiter, join } from 'node:path'
import { existsSync, readFileSync } from 'node:fs'

const runtimeDir = process.env.DSH_TAURI_RUNTIME_DIR
const home = process.env.DSH_TAURI_HOME
if (!runtimeDir || !home) { console.error('dsh desktop carrier: DSH_TAURI_RUNTIME_DIR and DSH_TAURI_HOME are required'); process.exit(2) }
const installAnchor = join(runtimeDir, 'node_modules', '@deepseek-ai', 'dsh', 'package.json')
if (!existsSync(installAnchor)) { console.error(`dsh desktop carrier: DSH runtime missing at ${installAnchor}`); process.exit(2) }
const requireFromRuntime = createRequire(installAnchor)
const importFrom = async (specifier) => import(pathToFileURL(requireFromRuntime.resolve(specifier)).href)
const boot = await importFrom('@deepseek-ai/dsh-app-boot')
const profileBoot = await importFrom('@deepseek-ai/dsh/profile-boot')

const runtimeVersion = JSON.parse(readFileSync(installAnchor, 'utf8')).version
const primaryRuntime = process.env.DSH_PRIMARY_RUNTIME || join(home, 'dsh-runtimes', 'dsh-primary-runtime')
process.env.DSH_HOME = home
process.env.DSH_PRIMARY_RUNTIME = primaryRuntime
process.env.DSH_CLIENT_VERSION ??= runtimeVersion

const projectDir = join(home, 'profiles', 'desktop')
if (!existsSync(join(projectDir, 'package.json'))) {
  console.error(`dsh desktop carrier: desktop profile missing at ${projectDir}`)
  process.exit(2)
}
const pnpm = join(primaryRuntime, 'dependencies', 'pnpm', 'bin', 'pnpm.mjs')
const nodeBin = join(primaryRuntime, 'dependencies', 'node', 'bin')
const packageManager = existsSync(pnpm)
  ? { command: process.execPath, args: [pnpm], env: { ...process.env, DSH_DESKTOP_NODE_EXECUTABLE: process.execPath, PATH: `${nodeBin}${delimiter}${process.env.PATH ?? ''}` } }
  : undefined

const requestedPort = Number.parseInt(process.env.DSH_TAURI_PORT ?? '0', 10)
let port = Number.isInteger(requestedPort) && requestedPort >= 0 && requestedPort <= 65535 ? requestedPort : 0
if (port !== 0) {
  port = await new Promise((resolve) => {
    const probe = createServer()
    probe.once('error', () => resolve(0))
    probe.listen(port, '127.0.0.1', () => probe.close(() => resolve(port)))
  })
  if (port === 0) console.error('dsh desktop carrier: preferred port is busy; using an OS-assigned port')
}

try {
  const profile = boot.loadProfileDirectory('dsh', projectDir, installAnchor)
  boot.reportSkippedBundles('dsh', profile)
  const { shutdown } = await profileBoot.runProfile({
    environment: boot.loadLayeredEnv('dsh'),
    profile: 'desktop',
    resolvedProfile: { profile, installAnchor },
    patchFiles: [],
    args: ['--no-open', '--host', '127.0.0.1', '--port', String(port)],
    ...(packageManager === undefined ? {} : { packageManager }),
  })
  process.once('SIGTERM', () => { void shutdown.shutdown(0) })
} catch (error) {
  console.error('dsh desktop carrier: desktop profile failed to start:', error)
  process.exitCode = 1
}