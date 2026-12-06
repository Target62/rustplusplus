import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from 'react';
import { useQueryClient } from '@tanstack/react-query';
import type { Me, Role, TokenPair } from '../api/contracts';
import { decodeMe } from '../api/decoders';
import { describeError, isApiError } from '../api/errors';
import { useApi } from '../api/ApiContext';

export type AuthState =
  | { status: 'loading' }
  | { status: 'signed_out' }
  | { status: 'error'; message: string }
  | { status: 'signed_in'; me: Me };

interface AuthContextValue {
  state: AuthState;
  /** Called by the sign-in screen once the device flow returned tokens. */
  completeSignIn: (tokens: TokenPair) => Promise<void>;
  signOut: () => Promise<void>;
  retry: () => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export const STAFF_ROLES: readonly Role[] = ['editor', 'admin'];

export function hasRole(me: Me, role: 'editor' | 'admin'): boolean {
  if (role === 'editor') return me.roles.includes('editor') || me.roles.includes('admin');
  return me.roles.includes('admin');
}

export function AuthProvider({ children }: { children: ReactNode }) {
  const client = useApi();
  const qc = useQueryClient();
  const [state, setState] = useState<AuthState>({ status: 'loading' });
  const [attempt, setAttempt] = useState(0);

  const loadMe = useCallback(async () => {
    const me = await client.get('/v1/me', decodeMe);
    setState({ status: 'signed_in', me });
  }, [client]);

  // Bootstrap from the refresh token kept in sessionStorage.
  useEffect(() => {
    const live = { cancelled: false };
    void (async () => {
      if (!client.session.hasCredentials) {
        setState({ status: 'signed_out' });
        return;
      }
      setState({ status: 'loading' });
      try {
        await loadMe();
      } catch (e) {
        if (live.cancelled) return;
        if (isApiError(e) && (e.status === 401 || e.status === 403)) {
          client.session.clear(false);
          setState({ status: 'signed_out' });
        } else {
          setState({ status: 'error', message: describeError(e) });
        }
      }
    })();
    return () => {
      live.cancelled = true;
    };
  }, [client, loadMe, attempt]);

  // Refresh failure / explicit clear anywhere -> back to the sign-in screen.
  useEffect(
    () =>
      client.session.onSignedOut(() => {
        qc.clear();
        setState({ status: 'signed_out' });
      }),
    [client, qc],
  );

  const completeSignIn = useCallback(
    async (tokens: TokenPair) => {
      client.session.setTokens(tokens);
      await loadMe();
    },
    [client, loadMe],
  );

  const signOut = useCallback(async () => {
    try {
      if (client.session.accessToken) await client.request('POST', '/v1/auth/logout');
    } catch {
      /* best effort: local credentials are dropped regardless */
    }
    client.session.clear();
  }, [client]);

  const retry = useCallback(() => {
    setAttempt((n) => n + 1);
  }, []);

  const value = useMemo(
    () => ({ state, completeSignIn, signOut, retry }),
    [state, completeSignIn, signOut, retry],
  );
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth(): AuthContextValue {
  const v = useContext(AuthContext);
  if (!v) throw new Error('useAuth outside AuthProvider');
  return v;
}

/** The signed-in user. Only call below `<RoleGate>`. */
export function useMe(): Me {
  const { state } = useAuth();
  if (state.status !== 'signed_in') throw new Error('useMe requires a signed-in user');
  return state.me;
}
