import { Copy, ExternalLink } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { api, isCommandError } from '../lib/api';
import type { DeviceAuthStart } from '../lib/contracts';
import { authEventStore, pushToast, refreshMe, toastError } from '../state/app';
import { Dialog } from './Dialog';
import { Button } from './ui';

export interface SteamSignIn {
  /** Start the device-code login (opens Steam in the browser). */
  start: () => Promise<void>;
  busy: boolean;
  /** Set when the login service is not wired into this build (`not_integrated`). */
  unavailable: string | null;
  /** The "Finish logging in" dialog; render it once. */
  dialog: ReactNode;
}

/**
 * Steam device-code login shared by the account card and the re-login that confirms a
 * sensitive action (SEC-204). `onComplete` runs after a successful login.
 */
export function useSteamSignIn(onComplete?: () => void): SteamSignIn {
  const [auth, setAuth] = useState<DeviceAuthStart | null>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const open = auth !== null;
  const completeRef = useRef(onComplete);
  useEffect(() => {
    completeRef.current = onComplete;
  });

  // The core reports the outcome of the browser sign-in (`app://auth`). The effect runs after
  // the dialog has opened, so an outcome may already be in the store by then (a fast core, a
  // busy machine): handle the current value first, then every change (F-38).
  useEffect(() => {
    if (!open) return undefined;
    const handle = () => {
      const ev = authEventStore.get();
      if (!ev || ev.state === 'pending') return;
      authEventStore.set(null);
      setAuth(null);
      switch (ev.state) {
        case 'complete':
          pushToast({ level: 'success', title: 'Logged in', body: 'This PC is linked to Steam.' });
          void refreshMe();
          completeRef.current?.();
          break;
        case 'denied':
          pushToast({
            level: 'warning',
            title: 'Login cancelled',
            body: 'The request was denied.',
          });
          break;
        case 'expired':
          pushToast({
            level: 'warning',
            title: 'Login expired',
            body: 'The code expired before it was approved. Try again.',
          });
          break;
        case 'failed':
          pushToast({ level: 'error', title: 'Login failed', body: ev.message });
          break;
      }
    };
    const unsubscribe = authEventStore.subscribe(handle);
    handle();
    return unsubscribe;
  }, [open]);

  const start = async () => {
    setBusy(true);
    setUnavailable(null);
    authEventStore.set(null);
    try {
      setAuth(await api.signIn());
    } catch (err) {
      if (isCommandError(err, 'not_integrated')) setUnavailable(err.message);
      else toastError('Login failed', err);
    } finally {
      setBusy(false);
    }
  };

  const dialog = (
    <Dialog
      open={open}
      title="Finish logging in"
      onClose={() => setAuth(null)}
      description="We opened Steam login in your browser. Check that it shows this code, then approve."
      footer={
        <Button variant="ghost" onClick={() => setAuth(null)}>
          Cancel
        </Button>
      }
    >
      {auth && (
        <div className="device-code">
          <p
            className="device-code__code display tabular"
            aria-label={`Code ${auth.user_code.split('').join(' ')}`}
          >
            {auth.user_code}
          </p>
          <p className="subtle">
            Expires in {Math.round(auth.expires_in_s / 60)} minutes. This window updates when you
            approve.
          </p>
          <div className="device-code__url">
            <ExternalLink size={14} aria-hidden />
            <span className="path" title={auth.verification_url}>
              {auth.verification_url}
            </span>
            <Button
              size="sm"
              variant="secondary"
              icon={Copy}
              onClick={() =>
                void navigator.clipboard.writeText(auth.verification_url).then(
                  () => setCopied(true),
                  () => setCopied(false),
                )
              }
            >
              {copied ? 'Copied' : 'Copy link'}
            </Button>
          </div>
        </div>
      )}
    </Dialog>
  );

  return { start, busy, unavailable, dialog };
}
