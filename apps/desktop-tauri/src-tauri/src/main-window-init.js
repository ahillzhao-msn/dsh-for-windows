(() => {
  'use strict';
  const CHANNEL = 'dsh-tauri-startup';
  const post = (event, fields) => {
    try {
      const payload = { channel: CHANNEL, event, t: Math.round(performance.now()) };
      if (fields) for (const key of Object.keys(fields)) payload[key] = fields[key];
      window.chrome?.webview?.postMessage(JSON.stringify(payload));
    } catch {}
  };
  try {
    if (!/^http:\/\/(127(?:\.\d{1,3}){3}|localhost|\[::1\])(:\d+)?$/.test(location.origin)) return;
    if (window.__dshTauriMainInit) return;
    window.__dshTauriMainInit = true;
    post('document-start');

    const startedAt = performance.now();
    const startupCacheUntil = startedAt + 30000;
    const nativeFetch = window.fetch.bind(window);

    // Read-only Host RPCs only. Writes and streams never enter this layer.
    // The completed-response cache is active only during the first 30 seconds
    // of a document and only for the short TTLs listed below.
    const READ_ONLY = new Map([
      ['/api/models/catalog', 1000],
      ['/api/web/listProviders', 1000],
      ['/api/agentPresets/list', 1000],
      ['/api/llm/listProviders', 1000],
      ['/api/llm/listConfigurableProviders', 1000],
      ['/api/schedule/catalog', 1000],
      ['/api/commands/list', 1000],
      ['/api/skills/list', 1000],
      ['/api/permissionPresets/catalog', 1000],
      ['/api/credentials/describe', 250],
      ['/api/settings/describe', 250],
      ['/api/pluginInventory/list', 250],
      ['/api/dynamicCordisRunner/inventory', 250],
      ['/api/session/list', 0],
      ['/api/account/getProfile', 0],
      ['/api/account/getBalance', 0],
      ['/api/account/getNotifications', 0],
      ['/api/remoteConnection/status', 0],
    ]);
    const OBSERVED = new Set([
      '/api/session/list',
      '/api/account/getProfile',
      '/api/account/getBalance',
      '/api/account/getNotifications',
    ]);
    const inFlight = new Map();
    const completedCache = new Map();
    const coalescedCounts = {};
    let coalesceTimer = null;

    const recordCoalesced = (path) => {
      coalescedCounts[path] = (coalescedCounts[path] ?? 0) + 1;
      if (coalesceTimer !== null) return;
      coalesceTimer = setTimeout(() => {
        const counts = {};
        for (const key of Object.keys(coalescedCounts)) counts[key] = coalescedCounts[key];
        for (const key of Object.keys(coalescedCounts)) delete coalescedCounts[key];
        coalesceTimer = null;
        post('api-coalesced', { paths: counts });
      }, 1000);
    };

    const abortError = (signal) => signal?.reason ?? new DOMException('The operation was aborted.', 'AbortError');
    const abortable = (promise, signal) => {
      if (!signal) return promise;
      if (signal.aborted) return Promise.reject(abortError(signal));
      return new Promise((resolve, reject) => {
        let settled = false;
        const onAbort = () => {
          if (settled) return;
          settled = true;
          signal.removeEventListener('abort', onAbort);
          reject(abortError(signal));
        };
        signal.addEventListener('abort', onAbort, { once: true });
        promise.then(
          (value) => {
            if (settled) return;
            settled = true;
            signal.removeEventListener('abort', onAbort);
            resolve(value);
          },
          (error) => {
            if (settled) return;
            settled = true;
            signal.removeEventListener('abort', onAbort);
            reject(error);
          },
        );
      });
    };

    const respond = (entry, rpcId) => {
      const headers = new Headers(entry.headers);
      headers.delete('content-length');
      if (entry.parsed && typeof entry.parsed === 'object' && typeof entry.parsed.rpcId === 'string') {
        const envelope = Object.assign({}, entry.parsed, { rpcId });
        return new Response(JSON.stringify(envelope), {
          status: entry.status,
          statusText: entry.statusText,
          headers,
        });
      }
      return new Response(entry.text, { status: entry.status, statusText: entry.statusText, headers });
    };

    window.fetch = function tauriObservedFetch(input, init) {
      let request;
      try {
        request = input instanceof Request && init === undefined ? input : new Request(input, init);
      } catch {
        return nativeFetch(input, init);
      }
      try {
        if (request.method !== 'POST') return nativeFetch(request);
        const url = new URL(request.url);
        if (url.origin !== location.origin) return nativeFetch(request);
        const ttl = READ_ONLY.get(url.pathname);
        if (ttl === undefined) return nativeFetch(request);
        const contentType = (request.headers.get('content-type') || '').toLowerCase();
        if (!contentType.includes('application/json')) return nativeFetch(request);
        const signal = init?.signal ?? (input instanceof Request ? input.signal : undefined);
        return (async () => {
          if (signal?.aborted) throw abortError(signal);
          const bodyText = await abortable(request.clone().text(), signal);
          let envelope;
          try {
            envelope = JSON.parse(bodyText);
          } catch {
            return nativeFetch(request);
          }
          if (!envelope || typeof envelope !== 'object' || typeof envelope.rpcId !== 'string') return nativeFetch(request);
          const rpcId = envelope.rpcId;
          const bodyWithoutId = Object.assign({}, envelope);
          delete bodyWithoutId.rpcId;
          const key = url.pathname + '|' + JSON.stringify(bodyWithoutId);
          const now = performance.now();
          if (now < startupCacheUntil && ttl > 0) {
            const hit = completedCache.get(key);
            if (hit && now - hit.at <= hit.ttl) {
              recordCoalesced(url.pathname);
              return respond(hit, rpcId);
            }
            if (hit) completedCache.delete(key);
          }
          let shared = inFlight.get(key);
          if (shared) {
            recordCoalesced(url.pathname);
          } else {
            const network = (async () => {
              const started = performance.now();
              const headers = new Headers(request.headers);
              headers.delete('content-length');
              const sharedRequest = new Request(request.url, {
                method: 'POST',
                headers,
                body: bodyText,
              });
              const response = await nativeFetch(sharedRequest);
              const text = await response.text();
              let parsed;
              try {
                parsed = JSON.parse(text);
              } catch {
                parsed = undefined;
              }
              const entry = {
                at: performance.now(),
                ttl,
                status: response.status,
                statusText: response.statusText,
                headers: response.headers,
                parsed,
                text,
                durationMs: Math.round(performance.now() - started),
              };
              if (parsed && typeof parsed === 'object' && typeof parsed.rpcId === 'string' && ttl > 0 && performance.now() < startupCacheUntil) {
                completedCache.set(key, entry);
              }
              if (OBSERVED.has(url.pathname)) {
                post('api-complete', { path: url.pathname, ms: entry.durationMs, status: entry.status });
              }
              return entry;
            })();
            inFlight.set(key, network);
            network.finally(() => {
              if (inFlight.get(key) === network) inFlight.delete(key);
            }).catch(() => {});
            shared = network;
          }
          const entry = await abortable(shared, signal);
          return respond(entry, rpcId);
        })();
      } catch {
        return nativeFetch(input, init);
      }
    };

    const NativeWebSocket = window.WebSocket;
    if (typeof NativeWebSocket === 'function') {
      const ObservedWebSocket = function (url, protocols) {
        const socket = protocols === undefined ? new NativeWebSocket(url) : new NativeWebSocket(url, protocols);
        try {
          const path = new URL(url, location.href).pathname;
          socket.addEventListener('open', () => post('ws-open', { path }));
          let first = true;
          socket.addEventListener('message', () => {
            if (!first) return;
            first = false;
            post('ws-first-message', { path });
          });
          socket.addEventListener('close', () => post('ws-close', { path }));
        } catch {}
        return socket;
      };
      ObservedWebSocket.prototype = NativeWebSocket.prototype;
      for (const key of ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED']) {
        const value = NativeWebSocket[key];
        if (value !== undefined) ObservedWebSocket[key] = value;
      }
      window.WebSocket = ObservedWebSocket;
    }

    const nativeWarn = console.warn;
    console.warn = function (...args) {
      try {
        if (args.some((value) => typeof value === 'string' && value.includes('generation is still not ready'))) post('connection-slow');
      } catch {}
      return nativeWarn.apply(this, args);
    };

    document.addEventListener('DOMContentLoaded', () => post('dom-content-loaded'), { once: true });
    window.addEventListener('load', () => post('load'), { once: true });

    let inputSeen = false;
    const inputTimer = setInterval(() => {
      try {
        if (inputSeen || !document.querySelector('[role="textbox"]')) return;
        inputSeen = true;
        clearInterval(inputTimer);
        post('ui-input');
      } catch {}
    }, 100);
    setTimeout(() => clearInterval(inputTimer), 60000);
  } catch {
    try { post('init-error'); } catch {}
  }
})();