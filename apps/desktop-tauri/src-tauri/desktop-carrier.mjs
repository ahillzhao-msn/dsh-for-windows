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

// Unified Host HTTP API gateway: every Host fetch goes through the same standard
// interface, with security, performance, and redacted logging observers.
const nativeFetch = globalThis.fetch.bind(globalThis)

class HttpSecurityError extends Error {
  constructor(message) { super(message); this.name = 'HttpSecurityError' }
}

function isLoopbackHost(hostname) {
  return hostname === 'localhost' || hostname === '127.0.0.1' || hostname === '[::1]' || hostname === '::1'
}

/** Cross-cutting security policy for outbound Host HTTP API requests. */
class SecurityObserver {
  constructor() { this.name = 'security' }
  onRequest(context) {
    const { url, headers } = context
    if (url.username !== '' || url.password !== '') {
      throw new HttpSecurityError('embedded credentials in URL are forbidden')
    }
    const hasCredential = headers.has('authorization') || headers.has('x-dsh-auth-token') || headers.has('cookie')
    const secure = url.protocol === 'https:' || (url.protocol === 'http:' && isLoopbackHost(url.hostname))
    if (hasCredential && !secure) {
      throw new HttpSecurityError('credential-bearing requests require HTTPS (or loopback HTTP)')
    }
    if (url.protocol === 'http:' && !isLoopbackHost(url.hostname)) context.data.set('http.security.insecure', true)
  }
  onResponse(context) {
    if (context.url.protocol !== 'https:' || typeof context.response?.url !== 'string') return
    try {
      if (new URL(context.response.url).protocol === 'http:') context.data.set('http.security.downgrade', true)
    } catch {
      // A malformed final URL is reported by the logging observer through its sanitized request URL.
    }
  }
}

/** Records latency, outcome, and slow requests for every Host HTTP API call. */
class HttpPerformanceObserver {
  constructor(options = {}) {
    this.name = 'performance'
    this.slowThresholdMs = options.slowThresholdMs ?? 5000
    this.metrics = { requests: 0, failures: 0, slow: 0, totalDurationMs: 0, byOrigin: new Map() }
  }
  record(context) {
    const status = context.response?.status
    const failure = context.error !== undefined || (typeof status === 'number' && status >= 400)
    this.metrics.requests += 1
    this.metrics.totalDurationMs += context.durationMs
    if (failure) this.metrics.failures += 1
    if (context.durationMs >= this.slowThresholdMs) {
      this.metrics.slow += 1
      context.data.set('http.performance.slow', true)
    }
    if (typeof status === 'number' && status >= 500) context.data.set('http.performance.serverError', true)
    const origin = context.url.origin
    const current = this.metrics.byOrigin.get(origin) ?? { requests: 0, failures: 0, totalDurationMs: 0 }
    current.requests += 1
    if (failure) current.failures += 1
    current.totalDurationMs += context.durationMs
    this.metrics.byOrigin.set(origin, current)
  }
  onResponse(context) { this.record(context) }
  onError(context) { this.record(context) }
  snapshot() {
    return {
      requests: this.metrics.requests,
      failures: this.metrics.failures,
      slow: this.metrics.slow,
      totalDurationMs: Math.round(this.metrics.totalDurationMs),
      byOrigin: Object.fromEntries([...this.metrics.byOrigin].map(([origin, value]) => [origin, { ...value, totalDurationMs: Math.round(value.totalDurationMs) }])),
    }
  }
}

/** Structured, redacted log lines for every Host HTTP API request. */
class HttpLoggingObserver {
  constructor() { this.name = 'logging' }
  sanitizedUrl(url) {
    if (url.protocol === 'data:' || url.protocol === 'blob:') return url.protocol + '[redacted]'
    const pathname = url.pathname.length > 160 ? url.pathname.slice(0, 157) + '...' : url.pathname
    return url.origin + pathname + (url.search !== '' ? '?[redacted]' : '')
  }
  flags(context) {
    const flags = []
    if (context.data.has('http.performance.slow')) flags.push('slow')
    if (context.data.has('http.security.insecure')) flags.push('insecure')
    if (context.data.has('http.security.downgrade')) flags.push('downgrade')
    return flags.length === 0 ? '' : ' flags=' + flags.join(',')
  }
  onResponse(context) {
    context.log('[http-api] ' + context.method + ' ' + this.sanitizedUrl(context.url) + ' status=' + context.response.status + ' durationMs=' + context.durationMs + this.flags(context))
  }
  onError(context) {
    const errorName = context.error?.name ?? 'Error'
    const cause = context.error?.cause?.code ?? context.error?.code
    context.log('[http-api] ' + context.method + ' ' + this.sanitizedUrl(context.url) + ' error=' + errorName + (cause === undefined ? '' : '(' + cause + ')') + ' durationMs=' + context.durationMs + this.flags(context))
  }
}

/** Standard HTTP API interface; all Host fetch traffic is routed through it. */
class HttpGateway {
  constructor(options) {
    this.fetchImpl = options.fetchImpl
    this.log = options.logger
    this.observers = []
    this.sequence = 0
  }
  use(observer) {
    if (observer === null || typeof observer !== 'object' || typeof observer.name !== 'string' || observer.name.trim() === '') {
      throw new TypeError('HTTP observer requires a non-empty name')
    }
    this.observers.push(observer)
    return () => {
      const index = this.observers.indexOf(observer)
      if (index >= 0) this.observers.splice(index, 1)
    }
  }
  async notify(stage, context, fatal = false) {
    for (const observer of this.observers) {
      const hook = observer[stage]
      if (typeof hook !== 'function') continue
      try {
        await hook.call(observer, context)
      } catch (error) {
        if (fatal && error instanceof HttpSecurityError) throw error
        this.log('[http-api] observer ' + observer.name + ' failed in ' + stage + ': ' + (error?.name ?? 'Error'))
      }
    }
  }
  async fetch(input, init) {
    const request = input instanceof Request && init === undefined ? input : new Request(input, init)
    const context = {
      id: ++this.sequence,
      gateway: this,
      request,
      url: new URL(request.url),
      method: request.method,
      headers: request.headers,
      startedAt: performance.now(),
      durationMs: 0,
      data: new Map(),
      log: this.log,
    }
    try {
      await this.notify('onRequest', context, true)
    } catch (error) {
      context.error = error
      context.durationMs = Math.ceil(performance.now() - context.startedAt)
      await this.notify('onError', context)
      throw error
    }
    try {
      const response = await this.fetchImpl(request)
      context.response = response
      context.durationMs = Math.ceil(performance.now() - context.startedAt)
      await this.notify('onResponse', context)
      return response
    } catch (error) {
      context.error = error
      context.durationMs = Math.ceil(performance.now() - context.startedAt)
      await this.notify('onError', context)
      throw error
    }
  }
  snapshot() {
    const observers = Object.fromEntries(this.observers.filter((observer) => typeof observer.snapshot === 'function').map((observer) => [observer.name, observer.snapshot()]))
    return { requests: this.sequence, observers }
  }
}

function installHttpGateway() {
  const gateway = new HttpGateway({ fetchImpl: nativeFetch, logger: (line) => console.error(line) })
  gateway.use(new SecurityObserver())
  gateway.use(new HttpPerformanceObserver())
  gateway.use(new HttpLoggingObserver())
  globalThis.fetch = gateway.fetch.bind(gateway)
  process.once('exit', () => {
    try { console.error('[http-api] summary ' + JSON.stringify(gateway.snapshot())) } catch {}
  })
  console.error('[http-api] gateway installed; observers=security,performance,logging')
  return gateway
}

const httpGateway = installHttpGateway()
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