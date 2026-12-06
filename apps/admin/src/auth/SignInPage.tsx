import { useCallback, useEffect, useRef, useState } from 'react';
import { Navigate, useLocation } from 'react-router-dom';
import { ExternalLink, KeyRound } from 'lucide-react';
import { useApi } from '../api/ApiContext';
import type { DeviceAuthStart } from '../api/contracts';
import { decodeDeviceAuthStart, decodeDeviceToken } from '../api/decoders';
import { describeError } from '../api/errors';
import { Button, CopyButton } from '../components/ui';
import { BrandMark } from '../components/Shell';
import { LOGIN_BACKGROUND, brandAsset } from '../components/brand/assets';
import { useAuth } from './AuthProvider';
import { abortableSleep, pollDeviceFlow } from './deviceFlow';

type Phase =
  | { name: 'idle' }
  | { name: 'starting' }
  | { name: 'waiting'; start: DeviceAuthStart; note: string | null }
  | { name: 'failed'; message: string };

/** Only ever open http(s) URLs coming from the API (blocks `javascript:` etc.). */
export function safeHttpUrl(u: string): string | null {
  try {
    const url = new URL(u);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.toString() : null;
  } catch {
    return null;
  }
}

export function SignInPage() {
  const api = useApi();
  const { state, completeSignIn } = useAuth();
  const loc = useLocation();
  const [phase, setPhase] = useState<Phase>({ name: 'idle' });
  const abortRef = useRef<AbortController | null>(null);

  useEffect(
    () => () => {
      abortRef.current?.abort();
    },
    [],
  );

  const begin = useCallback(async () => {
    abortRef.current?.abort();
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    setPhase({ name: 'starting' });
    try {
      const start = await api.request('POST', '/v1/auth/device', {
        auth: false,
        decode: decodeDeviceAuthStart,
        signal: ctrl.signal,
      });
      setPhase({ name: 'waiting', start, note: null });
      const url = safeHttpUrl(start.verification_url);
      if (url) window.open(url, '_blank', 'noopener,noreferrer');
      const result = await pollDeviceFlow(
        start,
        {
          poll: (deviceCode, signal) =>
            api.request('POST', '/v1/auth/device/token', {
              auth: false,
              body: { device_code: deviceCode },
              decode: decodeDeviceToken,
              signal,
            }),
          sleep: abortableSleep,
          now: Date.now,
          onWait: (_ms, reason) => {
            const note =
              reason === 'slow_down'
                ? 'Server asked us to poll less often — still waiting.'
                : reason === 'rate_limited'
                  ? 'Rate limited — backing off.'
                  : reason === 'network'
                    ? 'Connection problem — retrying.'
                    : null;
            setPhase((p) => (p.name === 'waiting' ? { ...p, note } : p));
          },
        },
        ctrl.signal,
      );
      if (result.status === 'complete') await completeSignIn(result.tokens);
      else if (result.status === 'denied')
        setPhase({ name: 'failed', message: 'Login was denied in the browser.' });
      else if (result.status === 'expired')
        setPhase({ name: 'failed', message: 'The code expired. Start again.' });
    } catch (e) {
      if (!ctrl.signal.aborted) setPhase({ name: 'failed', message: describeError(e) });
    }
  }, [api, completeSignIn]);

  if (state.status === 'signed_in') {
    const from = (loc.state as { from?: string } | null)?.from;
    return <Navigate to={from && from !== '/signin' ? from : '/'} replace />;
  }

  const verifyUrl = phase.name === 'waiting' ? safeHttpUrl(phase.start.verification_url) : null;

  return (
    <main className="signin">
      <img
        className="signin-bg"
        src={brandAsset(LOGIN_BACKGROUND)}
        alt=""
        aria-hidden="true"
        width={1672}
        height={941}
        decoding="async"
        fetchPriority="low"
      />
      <div className="signin-card">
        <BrandMark large />
        <h1>Staff console</h1>
        <p className="signin-lead">
          Review, approve and export League <span className="accent-script">Highlights</span>.
          Access is limited to CSL editors and admins.
        </p>

        {phase.name === 'waiting' ? (
          <div className="signin-wait">
            <p className="signin-step">Confirm this code on the Steam login page:</p>
            <div className="usercode" aria-label={`Your code is ${phase.start.user_code}`}>
              {phase.start.user_code}
            </div>
            <div className="signin-actions">
              {verifyUrl ? (
                <a
                  className="btn btn-primary btn-md"
                  href={verifyUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  <ExternalLink size={14} aria-hidden /> Open Steam login
                </a>
              ) : null}
              <CopyButton value={phase.start.user_code} label="Copy code" size="md" />
            </div>
            <p className="signin-status" role="status">
              <span className="pulse" aria-hidden /> Waiting for approval…
              {phase.note ? <span className="signin-note"> {phase.note}</span> : null}
            </p>
            <Button
              variant="ghost"
              onClick={() => {
                abortRef.current?.abort();
                setPhase({ name: 'idle' });
              }}
            >
              Cancel
            </Button>
          </div>
        ) : (
          <div className="signin-wait">
            {phase.name === 'failed' ? (
              <p className="signin-error" role="alert">
                {phase.message}
              </p>
            ) : null}
            <Button
              variant="primary"
              size="md"
              icon={<KeyRound size={14} aria-hidden />}
              loading={phase.name === 'starting'}
              onClick={() => {
                void begin();
              }}
              data-autofocus
            >
              {phase.name === 'failed' ? 'Try again' : 'Login with Steam'}
            </Button>
          </div>
        )}
        <p className="signin-foot">
          A new tab opens Steam. Your Steam password is never shared with CSL Capture.
        </p>
      </div>
    </main>
  );
}
