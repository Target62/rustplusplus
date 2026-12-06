import type { TokenPair } from './contracts';

const REFRESH_KEY = 'csl.admin.refresh';

type Listener = () => void;

/**
 * Token custody.
 *  - access token: module memory only (never written to storage).
 *  - refresh token: `sessionStorage` (survives reload, dies with the tab). Trade-off documented in
 *    docs/agents/AGENT-09-admin.md: XSS could read it, so the app ships a strict CSP, has no
 *    `dangerouslySetInnerHTML`, and the backend rotates + revokes on reuse.
 */
export class Session {
  private access: string | null = null;
  private accessExpiresAt = 0;
  private inflight: Promise<boolean> | null = null;
  private signedOutListeners = new Set<Listener>();
  private changeListeners = new Set<Listener>();

  constructor(
    private readonly storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> = sessionStorage,
    private readonly now: () => number = Date.now,
  ) {}

  get accessToken(): string | null {
    return this.access;
  }
  get refreshToken(): string | null {
    return this.storage.getItem(REFRESH_KEY);
  }
  get hasCredentials(): boolean {
    return this.access !== null || this.refreshToken !== null;
  }
  /** Access token missing or within 10 s of expiry. */
  get accessStale(): boolean {
    return this.access === null || this.now() >= this.accessExpiresAt - 10_000;
  }

  setTokens(t: TokenPair): void {
    this.access = t.access_token;
    this.accessExpiresAt = t.access_expires_at;
    this.storage.setItem(REFRESH_KEY, t.refresh_token);
    this.changeListeners.forEach((l) => l());
  }

  clear(notify = true): void {
    this.access = null;
    this.accessExpiresAt = 0;
    this.storage.removeItem(REFRESH_KEY);
    if (notify) this.signedOutListeners.forEach((l) => l());
    this.changeListeners.forEach((l) => l());
  }

  onSignedOut(l: Listener): () => void {
    this.signedOutListeners.add(l);
    return () => this.signedOutListeners.delete(l);
  }
  onChange(l: Listener): () => void {
    this.changeListeners.add(l);
    return () => this.changeListeners.delete(l);
  }

  /**
   * Single-flight refresh. Concurrent callers share one `POST /v1/auth/refresh`.
   * `usedToken` is the access token the caller's failed request carried: if the session already
   * holds a different (newer) token, a refresh is not needed.
   * Resolves true when a usable access token exists afterwards.
   */
  refresh(
    doRefresh: (refreshToken: string) => Promise<TokenPair>,
    usedToken?: string,
  ): Promise<boolean> {
    if (usedToken !== undefined && this.access !== null && this.access !== usedToken) {
      return Promise.resolve(true);
    }
    if (this.inflight) return this.inflight;
    const rt = this.refreshToken;
    if (!rt) {
      this.clear();
      return Promise.resolve(false);
    }
    this.inflight = doRefresh(rt)
      .then((pair) => {
        this.setTokens(pair);
        return true;
      })
      .catch((e: unknown) => {
        // Only a definitive rejection ends the session; transient errors keep the refresh token.
        const status = (e as { status?: unknown }).status;
        if (status === 401 || status === 403 || status === 400) this.clear();
        throw e;
      })
      .finally(() => {
        this.inflight = null;
      });
    return this.inflight;
  }
}
