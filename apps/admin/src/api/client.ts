import { DecodeError, type Decoder } from './decode';
import { decodeApiError, decodeTokenPair } from './decoders';
import type { TokenPair } from './contracts';
import { ApiRequestError } from './errors';
import { Session } from './session';

export type QueryValue = string | number | boolean | null | undefined;

export interface RequestOptions<T> {
  query?: Record<string, QueryValue>;
  body?: unknown;
  decode?: Decoder<T>;
  /** Default true. Public endpoints (device flow, refresh) pass false. */
  auth?: boolean;
  signal?: AbortSignal;
}

export interface ApiClientOptions {
  baseUrl?: string;
  session: Session;
  /** Injected for tests / the dev fixture adapter. Resolved lazily so global stubs work. */
  fetchImpl?: typeof fetch;
  /**
   * ADR-0017 client rule: retry a refresh with the SAME token (10 s per attempt, 30 s total) after
   * a timeout, 408, 429, 5xx or transport error. Only safe once the server's idempotent retry
   * window is deployed (`CSL_REFRESH_GRACE_S` > 0). Against today's server (grace 0) a retry after
   * a committed rotation is token reuse and revokes the whole session, so this defaults to OFF:
   * a transient failure then surfaces as "connection problem, retrying later" and the next
   * refresh decides. See DECISIONS.md ADR-0017 (Agent 09 checklist, RC-10).
   */
  retryRefreshWithSameToken?: boolean;
  /** Test seams for the retry loop. */
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
}

export const REFRESH_ATTEMPT_TIMEOUT_MS = 10_000;
export const REFRESH_TOTAL_BUDGET_MS = 30_000;

function isTransientRefreshError(e: unknown): boolean {
  if (!(e instanceof ApiRequestError)) return false;
  if (e.kind === 'network') return true;
  return e.status === 408 || e.status === 429 || e.status >= 500;
}

export function buildUrl(base: string, path: string, query?: Record<string, QueryValue>): string {
  const q = new URLSearchParams();
  if (query) {
    for (const [k, v] of Object.entries(query)) {
      if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
    }
  }
  const qs = q.toString();
  return `${base.replace(/\/+$/, '')}${path}${qs ? `?${qs}` : ''}`;
}

function parseRetryAfter(h: string | null): number | null {
  if (!h) return null;
  const n = Number(h);
  return Number.isFinite(n) && n >= 0 ? Math.ceil(n) : null;
}

export class ApiClient {
  readonly session: Session;
  private readonly baseUrl: string;
  private readonly fetchImpl: typeof fetch | undefined;
  private readonly retryRefresh: boolean;
  private readonly sleep: (ms: number) => Promise<void>;
  private readonly now: () => number;

  constructor(opts: ApiClientOptions) {
    this.retryRefresh = opts.retryRefreshWithSameToken ?? false;
    this.sleep = opts.sleep ?? ((ms) => new Promise((r) => setTimeout(r, ms)));
    this.now = opts.now ?? Date.now;
    this.session = opts.session;
    this.baseUrl = opts.baseUrl ?? '';
    this.fetchImpl = opts.fetchImpl;
  }

  private doFetch(url: string, init: RequestInit): Promise<Response> {
    const f = this.fetchImpl ?? globalThis.fetch.bind(globalThis);
    return f(url, init);
  }

  /** Raw single HTTP exchange, mapping every failure to {@link ApiRequestError}. */
  private async exchange(
    method: string,
    path: string,
    opts: RequestOptions<unknown>,
    token: string | null,
  ): Promise<{ status: number; json: unknown; res: Response }> {
    const headers: Record<string, string> = { Accept: 'application/json' };
    if (opts.body !== undefined) headers['Content-Type'] = 'application/json';
    if (token) headers.Authorization = `Bearer ${token}`;
    let res: Response;
    try {
      res = await this.doFetch(buildUrl(this.baseUrl, path, opts.query), {
        method,
        headers,
        body: opts.body === undefined ? undefined : JSON.stringify(opts.body),
        signal: opts.signal,
        credentials: 'omit',
        cache: 'no-store',
      });
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') {
        throw new ApiRequestError('aborted', 0, 'aborted', 'Request aborted');
      }
      throw new ApiRequestError('network', 0, 'network', 'Network error');
    }
    let json: unknown;
    if (res.status !== 204) {
      const text = await res.text().catch(() => '');
      if (text) {
        try {
          json = JSON.parse(text);
        } catch {
          json = undefined;
        }
      }
    }
    if (!res.ok) {
      let code = `http_${res.status}`;
      let message = res.statusText || `HTTP ${res.status}`;
      try {
        const e = decodeApiError(json);
        code = e.code;
        message = e.message;
      } catch {
        /* non-ApiError body (proxy error page etc.) */
      }
      throw new ApiRequestError(
        'http',
        res.status,
        code,
        message,
        parseRetryAfter(res.headers.get('Retry-After')),
        json,
      );
    }
    return { status: res.status, json, res };
  }

  async request<T = void>(method: string, path: string, opts: RequestOptions<T> = {}): Promise<T> {
    const auth = opts.auth !== false;
    let token: string | null = null;
    if (auth) {
      if (this.session.accessStale && this.session.refreshToken) {
        await this.session.refresh((rt) => this.refreshTokens(rt));
      }
      token = this.session.accessToken;
    }
    let out: { json: unknown };
    try {
      out = await this.exchange(method, path, opts, token);
    } catch (e) {
      if (auth && e instanceof ApiRequestError && e.status === 401 && token) {
        // Access token rejected: refresh once (single-flight) and retry.
        let ok: boolean;
        try {
          ok = await this.session.refresh((rt) => this.refreshTokens(rt), token);
        } catch {
          ok = false;
        }
        if (!ok) throw e;
        out = await this.exchange(method, path, opts, this.session.accessToken);
      } else {
        throw e;
      }
    }
    if (!opts.decode) return undefined as T;
    try {
      return opts.decode(out.json);
    } catch (e) {
      if (e instanceof DecodeError) {
        throw new ApiRequestError('decode', 0, 'decode_error', e.message);
      }
      throw e;
    }
  }

  /**
   * `POST /v1/auth/refresh` (public, rotating). Used by the session single-flight.
   * 10 s timeout per attempt (surfaces as code `timeout`). Retrying with the same token is
   * behind {@link ApiClientOptions.retryRefreshWithSameToken} (default off, see there).
   */
  async refreshTokens(refreshToken: string): Promise<TokenPair> {
    const start = this.now();
    let delay = 1_000;
    for (;;) {
      try {
        return await this.refreshAttempt(refreshToken);
      } catch (e) {
        const left = REFRESH_TOTAL_BUDGET_MS - (this.now() - start);
        if (!this.retryRefresh || !isTransientRefreshError(e) || left <= delay) throw e;
        await this.sleep(delay);
        delay *= 2;
      }
    }
  }

  private async refreshAttempt(refreshToken: string): Promise<TokenPair> {
    const ctl = new AbortController();
    const flag = { timedOut: false };
    const timer = setTimeout(() => {
      flag.timedOut = true;
      ctl.abort();
    }, REFRESH_ATTEMPT_TIMEOUT_MS);
    try {
      return await this.request('POST', '/v1/auth/refresh', {
        auth: false,
        body: { refresh_token: refreshToken },
        decode: decodeTokenPair,
        signal: ctl.signal,
      });
    } catch (e) {
      if (flag.timedOut && e instanceof ApiRequestError && e.kind === 'aborted') {
        throw new ApiRequestError('network', 0, 'timeout', 'Refresh timed out');
      }
      throw e;
    } finally {
      clearTimeout(timer);
    }
  }

  get<T>(
    path: string,
    decode: Decoder<T>,
    query?: Record<string, QueryValue>,
    signal?: AbortSignal,
  ) {
    return this.request('GET', path, { decode, query, signal });
  }
  post<T>(path: string, decode: Decoder<T>, body?: unknown) {
    return this.request('POST', path, { decode, body: body ?? {} });
  }
  del(path: string) {
    return this.request('DELETE', path);
  }
}
