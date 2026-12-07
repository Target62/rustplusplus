import type { TokenPair } from './contracts';
import { decodeTokenPair } from './decoders';
import type { RefreshCoordination } from './refreshCoordination';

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
    /**
     * Cross-tab coordination (F-70, ADR-0017). Empty (no Web Locks / BroadcastChannel) means
     * in-tab single flight only.
     */
    private readonly coordination: RefreshCoordination = {},
  ) {
    coordination.channel?.subscribe((msg) => {
      this.adoptQueue = this.adoptQueue.then(() => this.adopt(msg)).catch(() => undefined);
    });
  }

  private adoptQueue: Promise<void> = Promise.resolve();

  /**
   * A pair broadcast by another tab. Adopted only when `key` is the SHA-256 of the refresh token
   * this tab currently holds, so tabs of other sessions or accounts ignore it. Never dropped:
   * messages are applied in arrival order.
   */
  private async adopt(msg: unknown): Promise<void> {
    const sha = this.coordination.sha256hex;
    if (!sha || typeof msg !== 'object' || msg === null) return;
    const { key, pair } = msg as { key?: unknown; pair?: unknown };
    if (typeof key !== 'string') return;
    const cur = this.refreshToken;
    if (cur === null || (await sha(cur)) !== key) return;
    let decoded: TokenPair;
    try {
      decoded = decodeTokenPair(pair);
    } catch {
      return;
    }
    // Re-check after the await: the token may have moved on meanwhile.
    if (this.refreshToken === cur) this.setTokens(decoded);
  }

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
    this.inflight = this.coordinated(doRefresh, rt)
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

  /** Network refresh with the new pair stored (no cross-tab logic). */
  private async networkRefresh(
    doRefresh: (refreshToken: string) => Promise<TokenPair>,
    rt: string,
  ): Promise<TokenPair> {
    const pair = await doRefresh(rt);
    this.setTokens(pair);
    return pair;
  }

  /**
   * One refresh per refresh token across tabs: Web Locks named by the token's SHA-256, then
   * re-read the held token (a broadcast pair may already have replaced it), else refresh and
   * broadcast `{ key: sha256(old), pair }`. Without locks/hash: in-tab single flight only.
   */
  private async coordinated(
    doRefresh: (refreshToken: string) => Promise<TokenPair>,
    rt: string,
  ): Promise<boolean> {
    const {
      locks,
      channel,
      sha256hex,
      handoverWaitMs = 250,
      handoverHoldMs = 500,
    } = this.coordination;
    if (!locks || !sha256hex) {
      await this.networkRefresh(doRefresh, rt);
      return true;
    }
    const key = await sha256hex(rt);
    return locks.run(
      'csl-admin-refresh:' + key,
      async (waited) => {
        // The holder broadcasts before releasing, but delivery is a separate task: give it a moment.
        if (waited && this.refreshToken === rt && handoverWaitMs > 0) {
          await new Promise<void>((r) => setTimeout(r, handoverWaitMs));
          await this.adoptQueue; // a message that arrived may still be hashing
        }
        const cur = this.refreshToken;
        if (cur === null) return false; // signed out meanwhile
        if (cur !== rt) return true; // another tab's pair already adopted
        const pair = await this.networkRefresh(doRefresh, rt);
        channel?.post({ key, pair });
        return true;
      },
      handoverHoldMs,
    );
  }
}
