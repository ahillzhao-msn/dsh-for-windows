// DeepSeek Harness desktop-profile carrier for the Tauri shell.
// Boots the same reserved `desktop` profile the Electron Desktop owns, from the
// same DSH_HOME, using the official DSH runtime; only the Electron shell is replaced.
import { createRequire, syncBuiltinESMExports } from 'node:module'
import { pathToFileURL } from 'node:url'
import { createServer } from 'node:net'
import { delimiter, join } from 'node:path'
import fs, { existsSync, readFileSync } from 'node:fs'

const runtimeDir = process.env.DSH_TAURI_RUNTIME_DIR
const home = process.env.DSH_TAURI_HOME
if (!runtimeDir || !home) { console.error('dsh desktop carrier: DSH_TAURI_RUNTIME_DIR and DSH_TAURI_HOME are required'); process.exit(2) }
const installAnchor = join(runtimeDir, 'node_modules', '@deepseek-ai', 'dsh', 'package.json')
if (!existsSync(installAnchor)) { console.error(`dsh desktop carrier: DSH runtime missing at ${installAnchor}`); process.exit(2) }
const requireFromRuntime = createRequire(installAnchor)
const importFrom = async (specifier) => import(pathToFileURL(requireFromRuntime.resolve(specifier)).href)

const runtimeVersion = JSON.parse(readFileSync(installAnchor, 'utf8')).version

const nativeFetch = globalThis.fetch.bind(globalThis)
const TRACE_LLM = process.env.DSH_TAURI_TRACE_LLM === '1'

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
    if (process.env.DSH_TAURI_TRACE_LLM === '1' && context.data.has('http.trace.llm')) {
      const frames = String(context.data.get('http.trace.llm')).split('\n').slice(1, 60).map((line) => line.trim()).join(' <- ')
      context.log('[llm-trace] ' + frames.slice(0, 6000))
    }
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
    this.route = null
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
    if (TRACE_LLM && context.url.hostname === 'api.deepseek.com' && context.url.pathname === '/anthropic/v1/messages') {
      context.data.set('http.trace.llm', new Error('llm-trace').stack ?? '')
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
      let routed = null
      if (this.route !== null) {
        try {
          routed = await this.route(request)
        } catch (error) {
          this.log('[http-api] route provider failed: ' + (error?.name ?? 'Error'))
        }
      }
      const response = routed ?? await this.fetchImpl(request)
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

// Standard PlatformSession API bridge. The Host publishes the account-scoped platform
// session and sends allowlisted profile requests here; Rust runs them inside the
// authenticated WebView2 platform session and returns a standard HTTP response.
class PlatformBridge {
  constructor() {
    this.session = null
    this.sessionSerialized = null
    this.sessionWaiters = new Set()
    this.pending = new Map()
    this.nextId = 1
    this.buffer = ''
    this.closed = false
    try {
      process.stdin.setEncoding('utf8')
      process.stdin.on('data', (chunk) => this.receive(chunk))
      process.stdin.on('end', () => this.close())
      process.stdin.on('error', () => this.close())
      process.stdin.resume?.()
    } catch {
      this.close()
    }
  }
  write(event) {
    try { process.stdout.write('DSH_TAURI_EVENT ' + JSON.stringify(event) + '\n') } catch {}
  }
  publishSession(session) {
    const serialized = JSON.stringify(session ?? null)
    if (serialized === this.sessionSerialized) return
    this.sessionSerialized = serialized
    this.session = session ?? null
    this.write({ type: 'platform-session', session: this.session })
    for (const waiter of this.sessionWaiters) waiter(this.session !== null)
    this.sessionWaiters.clear()
  }
  waitForSession(timeoutMs) {
    if (this.session !== null || this.closed) return Promise.resolve(this.session !== null)
    return new Promise((resolve) => {
      let settled = false
      const finish = (value) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        this.sessionWaiters.delete(onSession)
        resolve(value)
      }
      const onSession = (value) => finish(value)
      const timer = setTimeout(() => finish(false), timeoutMs)
      this.sessionWaiters.add(onSession)
    })
  }
  receive(chunk) {
    this.buffer += chunk
    let newline
    while ((newline = this.buffer.indexOf('\n')) >= 0) {
      const line = this.buffer.slice(0, newline).trim()
      this.buffer = this.buffer.slice(newline + 1)
      if (line === '') continue
      try {
        const message = JSON.parse(line)
        if (message?.type !== 'platform-api-response') continue
        const entry = this.pending.get(message.id)
        if (entry === undefined) continue
        this.pending.delete(message.id)
        clearTimeout(entry.timer)
        entry.resolve(message.error ? null : message)
        if (message.error) console.error('[platform-api] browser-session request failed: ' + String(message.error).slice(0, 200))
      } catch {
        console.error('[platform-api] ignored malformed response from shell')
      }
    }
  }
  close() {
    this.closed = true
    for (const waiter of this.sessionWaiters) waiter(false)
    this.sessionWaiters.clear()
    for (const entry of this.pending.values()) {
      clearTimeout(entry.timer)
      entry.resolve(null)
    }
    this.pending.clear()
  }
  async route(request) {
    if (this.closed || request.method !== 'GET') return null
    let url
    try { url = new URL(request.url) } catch { return null }
    if (url.pathname !== '/auth-api/v0/users/current' || url.search !== '') return null
    await this.waitForSession(6000)
    if (this.closed || this.session === null || url.origin !== this.session.origin) return null
    if (this.session.token === undefined || this.session.token === '') return null
    const headers = {}
    for (const [name, value] of request.headers) headers[name.toLowerCase()] = value
    const id = this.nextId++
    const reply = await new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.pending.delete(id)
        console.error('[platform-api] browser-session request timed out; using native fallback')
        resolve(null)
      }, 75000)
      this.pending.set(id, { timer, resolve })
      this.write({ type: 'platform-api-request', id, request: { method: request.method, url: request.url, headers } })
    })
    if (reply === null || reply.status === undefined) return null
    const responseHeaders = new Headers()
    if (Array.isArray(reply.headers)) {
      for (const pair of reply.headers) {
        if (Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'string') responseHeaders.set(pair[0], pair[1])
      }
    }
    if (!responseHeaders.has('content-type')) responseHeaders.set('content-type', 'application/json; charset=utf-8')
    const noBody = reply.status === 204 || reply.status === 205 || reply.status === 304
    try {
      return new Response(noBody ? null : (reply.body ?? ''), { status: reply.status, headers: responseHeaders })
    } catch {
      return null
    }
  }
}

const platformBridge = new PlatformBridge()
httpGateway.route = (request) => platformBridge.route(request)

// Publish the authenticated platform session to the shell for the lifetime of the
// account service. Credentials travel only over the private stdout pipe and are
// never written to a log or to the DSH Web document.
function watchPlatformSession(ctx) {
  if (!ctx || typeof ctx.inject !== 'function' || typeof ctx.effect !== 'function') {
    console.error('dsh desktop carrier: platform session publisher unavailable')
    return
  }
  try {
    ctx.inject(['deepseekAccount'], (accountCtx) => {
      const account = accountCtx.deepseekAccount
      accountCtx.effect(() => {
        const lifetime = new AbortController()
        const updates = (async () => {
          try {
            for await (const _state of account.watch(lifetime.signal, true)) {
              if (lifetime.signal.aborted) break
              platformBridge.publishSession(await account.getPlatformSession())
            }
          } catch {
            if (!lifetime.signal.aborted) console.error('dsh desktop carrier: platform session subscription failed')
          } finally {
            if (!lifetime.signal.aborted) platformBridge.publishSession(null)
          }
        })()
        return async () => {
          lifetime.abort()
          platformBridge.publishSession(null)
          await updates
        }
      })
    })
  } catch (error) {
    console.error('dsh desktop carrier: platform session publisher unavailable: ' + (error?.message ?? error))
  }
}

// The validated startup runtimes eagerly mount every declared agent preset's plugin tree
// during host boot, even when no session uses that preset. Activate each preset only
// when it is retained.
async function enableLazyAgentPresets() {
  if (process.env.DSH_TAURI_LAZY_PRESETS === '0') return
  try {
    const registry = await importFrom('@deepseek-ai/dsh-agent-preset-registry')
    const proto = registry.AgentPresetRegistry?.prototype
    if (proto?.register === undefined || proto?.retain === undefined || proto?.activate === undefined) return
    proto.register = async function registerLazyPreset(definition) {
      if (!definition.id.trim()) throw new Error('Preset id must not be empty')
      if (this.definitions.has(definition.id)) throw new Error(`Duplicate agent preset: ${definition.id}`)
      const record = { config: definition, context: this.ctx, ready: Promise.resolve() }
      this.definitions.set(definition.id, record)
      let disposed = false
      return async () => {
        if (disposed) return
        disposed = true
        this.definitions.delete(definition.id)
        await record.ready
        if (record.generation !== undefined) {
          record.generation.retired = true
          await this.collect(record.generation)
        }
      }
    }
    const ensureActivated = (owner, record) => {
      if (record.generation !== undefined || record.broken !== undefined) return Promise.resolve()
      if (record.lazyActivation !== undefined) return record.lazyActivation
      record.ready = owner.activate(record)
      record.lazyActivation = record.ready
      return record.ready
    }
    const retain = proto.retain
    proto.retain = async function retainLazyPreset(id) {
      const record = this.definitions.get(this.requested(id))
      if (record !== undefined) await ensureActivated(this, record)
      return retain.call(this, id)
    }
    console.error('dsh desktop carrier: lazy agent preset activation enabled')
  } catch (error) {
    console.error(`dsh desktop carrier: lazy agent preset activation unavailable: ${error}`)
  }
}
let releaseLazyBootSettings = () => {}

function enableNativeRealpathBeforeBoot() {
  if (process.env.DSH_TAURI_NATIVE_REALPATH === '0') return () => {}
  const original = fs.realpathSync
  const native = original?.native
  if (typeof native !== 'function') return () => {}
  const patched = function realpathSyncNative(path, options) {
    return options === undefined ? native.call(this, path) : native.call(this, path, options)
  }
  patched.native = native
  fs.realpathSync = patched
  syncBuiltinESMExports()
  console.error('dsh desktop carrier: native realpath enabled during boot')
  return () => {
    fs.realpathSync = original
    syncBuiltinESMExports()
  }
}

async function enableLazyBootSettings() {
  if (process.env.DSH_TAURI_LAZY_SETTINGS === '0') return
  try {
    const settings = await importFrom('@deepseek-ai/dsh-settings')
    const proto = settings.SettingsForms?.prototype
    if (proto?.describe === undefined) return
    const describe = proto.describe
    let suppressed = true
    proto.describe = function describeLazyBoot(options) {
      if (suppressed && arguments.length === 0) return []
      return describe.apply(this, arguments)
    }
    const originalWrite = process.stdout.write.bind(process.stdout)
    let tail = ''
    const release = () => {
      if (!suppressed) return
      suppressed = false
      process.stdout.write = originalWrite
    }
    process.stdout.write = function lazySettingsTokenWrite(...args) {
      const text = typeof args[0] === 'string' ? args[0] : Buffer.isBuffer(args[0]) ? args[0].toString('utf8') : ''
      tail = (tail + text).slice(-4096)
      if (tail.includes('token=')) release()
      return originalWrite(...args)
    }
    const timer = setTimeout(release, 30000)
    timer.unref?.()
    releaseLazyBootSettings = release
    console.error('dsh desktop carrier: lazy boot settings enabled')
  } catch (error) {
    console.error(`dsh desktop carrier: lazy boot settings unavailable: ${error}`)
  }
}

let restoreNativeRealpath = () => {}
const startupOptimizationVersions = new Set(['0.3.0-rc.5', '0.4.0-rc.2'])
if (startupOptimizationVersions.has(runtimeVersion)) {
  await enableLazyAgentPresets()
  await enableLazyBootSettings()
  restoreNativeRealpath = enableNativeRealpathBeforeBoot()
}

const boot = await importFrom('@deepseek-ai/dsh-app-boot')
const profileBoot = await importFrom('@deepseek-ai/dsh/profile-boot')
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
  const booted = await profileBoot.runProfile({
    environment: boot.loadLayeredEnv('dsh'),
    profile: 'desktop',
    resolvedProfile: { profile, installAnchor },
    patchFiles: [],
    args: ['--no-open', '--host', '127.0.0.1', '--port', String(port)],
    ...(packageManager === undefined ? {} : { packageManager }),
  })
  const { ctx, shutdown } = booted
  watchPlatformSession(ctx)
  process.once('SIGTERM', () => { void shutdown.shutdown(0) })
} catch (error) {
  console.error('dsh desktop carrier: desktop profile failed to start:', error)
  process.exitCode = 1
} finally {
  restoreNativeRealpath()
  releaseLazyBootSettings()
}