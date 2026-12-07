import {
  CheckCircle2,
  Circle,
  Copy,
  ExternalLink,
  Link2,
  Link2Off,
  LogIn,
  LogOut,
  Radio,
  Sparkles,
  Swords,
  Unplug,
} from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { FormatBanner } from '../components/brand/FormatBanner';
import { LEAGUE_BACKGROUND, brandAsset } from '../components/brand/assets';
import { Crown } from '../components/brand/Crown';
import { PARTNER_DESCRIPTOR } from '../components/brand/partner';
import { Wordmark } from '../components/Logo';
import { Dialog } from '../components/Dialog';
import { LiveScore } from '../components/LiveScore';
import { FeedList } from '../components/FeedList';
import { Badge, Button, Card, CardHeader, EmptyState, cx } from '../components/ui';
import { api, isCommandError } from '../lib/api';
import type { DeviceAuthStart } from '../lib/contracts';
import { formatDate } from '../lib/format';
import {
  authEventStore,
  feedStore,
  meStore,
  pushToast,
  refreshMe,
  settingsStore,
  statusStore,
  toastError,
} from '../state/app';
import { useStore } from '../state/store';

function AccountCard() {
  const { me, loaded } = useStore(meStore);
  const status = useStore(statusStore);
  const [auth, setAuth] = useState<DeviceAuthStart | null>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const open = auth !== null;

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

  const signIn = async () => {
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

  const signOut = async () => {
    setBusy(true);
    try {
      await api.signOut();
      await refreshMe();
    } catch (err) {
      toastError('Logout failed', err);
    } finally {
      setBusy(false);
    }
  };

  const dialog = (
    <Dialog
      open={auth !== null}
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

  if (!me) {
    // Login screen: CSL league art behind a dark scrim, the call to action on top.
    return (
      <section className="login-hero" aria-labelledby="account-title">
        <img
          className="login-hero__art"
          src={brandAsset(LEAGUE_BACKGROUND)}
          alt=""
          width={1672}
          height={941}
          decoding="async"
          fetchPriority="low"
          draggable={false}
        />
        <div className="login-hero__content">
          <Wordmark large />
          <h2 className="login-hero__title display" id="account-title">
            Login with Steam
          </h2>
          <p className="login-hero__lede">
            Link this PC to your Steam account so CSL tournament servers can send your{' '}
            <span className="accent-script">Highlights</span> here. You log in on Steam&apos;s own
            website: CSL Capture never sees your password.
          </p>
          {unavailable && (
            <div className="inline-note inline-note--warn" role="status">
              <Unplug size={16} aria-hidden />
              <div>
                <p className="inline-note__title">Login service not connected</p>
                <p>{unavailable} Auto-clipping and uploads unlock once it is available.</p>
              </div>
            </div>
          )}
          <Button
            variant="primary"
            size="lg"
            icon={LogIn}
            busy={busy || !loaded}
            onClick={signIn}
            disabled={Boolean(status?.signed_in)}
          >
            Login with Steam
          </Button>
          <p className="login-hero__foot">
            <Crown size={12} /> {PARTNER_DESCRIPTOR}
          </p>
        </div>
        {dialog}
      </section>
    );
  }

  return (
    <Card className="account" aria-labelledby="account-title">
      <CardHeader id="account-title" eyebrow="Account" title="Logged in with Steam" />
      <div className="account__body">
        <div className="account__id">
          <span className="avatar avatar--lg" aria-hidden>
            {me.display_name.slice(0, 2).toUpperCase()}
          </span>
          <div>
            <p className="account__name">{me.display_name}</p>
            <p className="subtle tabular">SteamID {me.steam_id}</p>
            <div className="chips-row">
              {me.roles.map((r) => (
                <Badge key={r} tone={r === 'player' ? 'neutral' : 'info'}>
                  {r}
                </Badge>
              ))}
            </div>
          </div>
        </div>
        <div className={cx('csl-link', me.csl_account ? 'is-linked' : 'is-unlinked')}>
          {me.csl_account ? <Link2 size={16} aria-hidden /> : <Link2Off size={16} aria-hidden />}
          <div>
            <p className="csl-link__title">
              {me.csl_account ? 'CSL account linked' : 'No CSL account linked'}
            </p>
            <p className="csl-link__sub">
              {me.csl_account
                ? `${me.csl_account.display_name}${me.csl_account.team_name ? ` · ${me.csl_account.team_name}` : ''} · since ${formatDate(me.csl_account.linked_at)}`
                : 'Your Steam account is not on a CSL clan roster yet, so matches cannot be matched to you.'}
            </p>
          </div>
        </div>
        <Button variant="ghost" icon={LogOut} busy={busy} onClick={signOut}>
          Log out
        </Button>
      </div>
      {dialog}
    </Card>
  );
}

function CheckItem({
  ok,
  title,
  detail,
  action,
}: {
  ok: boolean;
  title: string;
  detail: string;
  action?: ReactNode;
}) {
  return (
    <li className={cx('check', ok ? 'is-ok' : 'is-pending')}>
      {ok ? (
        <CheckCircle2 size={18} aria-hidden className="check__icon" />
      ) : (
        <Circle size={18} aria-hidden className="check__icon" />
      )}
      <div className="check__text">
        <p className="check__title">
          {title}
          <span className="visually-hidden">{ok ? ' — ready' : ' — not ready'}</span>
        </p>
        <p className="check__detail">{detail}</p>
      </div>
      {!ok && action}
    </li>
  );
}

function Readiness() {
  const status = useStore(statusStore);
  const settings = useStore(settingsStore);
  const rec = status?.recorder;
  const buffering = Boolean(status?.recorder_connected && rec?.state === 'buffering');
  const game = Boolean(status?.recorder_connected && rec?.target_process);
  const items = [
    {
      ok: Boolean(status?.signed_in),
      title: 'Logged in with Steam',
      detail: status?.signed_in ? 'Steam account linked to this PC.' : 'Login with Steam above.',
    },
    {
      ok: Boolean(status?.realtime_connected),
      title: 'Connected to CSL Capture cloud',
      detail: status?.realtime_connected
        ? 'Receiving live match events.'
        : 'Connects automatically after login.',
    },
    {
      ok: buffering,
      title: 'Replay buffer recording',
      detail: !status?.recorder_connected
        ? 'Recorder not running.'
        : buffering
          ? `Keeping the last ${settings?.replay.buffer_seconds ?? 120} s.`
          : 'Start the buffer on Home.',
      action:
        !buffering && status?.recorder_connected ? (
          <a className="card-link" href="#/">
            Home
          </a>
        ) : undefined,
    },
    {
      ok: game,
      title: 'Rust detected',
      detail: game
        ? `Capturing ${rec?.target_process ?? 'the game'}.`
        : 'Launch Rust — capture follows the game window.',
    },
    {
      ok: Boolean(settings?.clips.auto_clip),
      title: 'Auto-clip enabled',
      detail: settings?.clips.auto_clip
        ? `Saving highlights scored ${settings.clips.min_score}+.`
        : 'Turned off in Settings → Clips.',
      action:
        settings && !settings.clips.auto_clip ? (
          <a className="card-link" href="#/settings/clips">
            Settings
          </a>
        ) : undefined,
    },
  ];
  const ready = items.filter((i) => i.ok).length;
  return (
    <Card className="readiness" aria-labelledby="ready-title">
      <CardHeader
        id="ready-title"
        eyebrow="Auto-clip readiness"
        title={
          ready === items.length ? 'Ready for your match' : `${ready} of ${items.length} ready`
        }
        actions={
          <Badge tone={ready === items.length ? 'success' : 'warn'}>
            {ready === items.length ? 'Ready' : 'Action needed'}
          </Badge>
        }
      />
      <div className="readiness__bar" aria-hidden>
        {items.map((i, idx) => (
          <span key={i.title} className={cx(idx < ready && 'is-ok')} />
        ))}
      </div>
      <ul className="checks">
        {items.map((i) => (
          <CheckItem key={i.title} {...i} />
        ))}
      </ul>
    </Card>
  );
}

function Scoreboard() {
  const status = useStore(statusStore);
  const live = status?.live_match ?? null;
  return (
    <Card className="scoreboard" accent aria-labelledby="score-title">
      {live && <FormatBanner format={live.format} region={live.region} map={live.map} />}
      <CardHeader
        id="score-title"
        eyebrow="Live match"
        title={live?.tournament_name ?? (live ? 'CSL match' : 'No match in progress')}
        actions={
          live ? (
            <Badge tone="danger" icon={Radio}>
              Live
            </Badge>
          ) : undefined
        }
      />
      {live ? (
        <LiveScore match={live} size="lg" />
      ) : (
        <EmptyState icon={Swords} title="Nothing live right now" compact>
          {status?.realtime_connected
            ? 'When a CSL server starts a match with you on a clan roster, the scoreboard appears here.'
            : 'Live scores need a logged-in connection to CSL Capture cloud.'}
        </EmptyState>
      )}
    </Card>
  );
}

function Feed() {
  const feed = useStore(feedStore);
  return (
    <Card className="feed" aria-labelledby="feed-title">
      <CardHeader id="feed-title" eyebrow="Match feed" title="Round results & your highlights" />
      {feed.length === 0 ? (
        <EmptyState icon={Sparkles} title="Quiet for now" compact>
          Round results and your own highlights appear here after each round ends.
        </EmptyState>
      ) : (
        <FeedList entries={feed} live />
      )}
      <p className="subtle feed__note">
        Fair play: kills and enemy information are never shown during a live round.
      </p>
    </Card>
  );
}

export function Tournament() {
  return (
    <div className="page page--tournament">
      <div className="page__head">
        <div>
          <h1 className="page__title display">Tournament</h1>
          <p className="page__sub">Your CSL account, live match and auto-clip status.</p>
        </div>
      </div>
      <div className="tournament-grid">
        <Scoreboard />
        <AccountCard />
        <Feed />
        <Readiness />
      </div>
    </div>
  );
}
