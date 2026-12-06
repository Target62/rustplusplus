import { Clapperboard, CloudUpload, House, Settings, Swords, type LucideIcon } from 'lucide-react';
import { useState } from 'react';
import { api } from '../lib/api';
import { routePath, type Route } from '../router';
import { meStore, settingsStore, statusStore, toastError } from '../state/app';
import { useStore } from '../state/store';
import { Button, cx } from './ui';

interface NavItem {
  to: Route;
  label: string;
  icon: LucideIcon;
  match: Route['name'][];
}

const NAV: NavItem[] = [
  { to: { name: 'home' }, label: 'Home', icon: House, match: ['home'] },
  { to: { name: 'clips' }, label: 'Clips', icon: Clapperboard, match: ['clips', 'clip'] },
  { to: { name: 'tournament' }, label: 'Tournament', icon: Swords, match: ['tournament'] },
  { to: { name: 'uploads' }, label: 'Uploads', icon: CloudUpload, match: ['uploads'] },
  {
    to: { name: 'settings', section: null },
    label: 'Settings',
    icon: Settings,
    match: ['settings'],
  },
];

function initials(name: string): string {
  return name
    .split(/\s+/)
    .map((p) => p[0] ?? '')
    .join('')
    .slice(0, 2)
    .toUpperCase();
}

export function SaveClipButton({
  size = 'lg',
  className,
}: {
  size?: 'md' | 'lg';
  className?: string;
}) {
  const status = useStore(statusStore);
  const settings = useStore(settingsStore);
  const [busy, setBusy] = useState(false);
  const buffering = Boolean(status?.recorder_connected && status.recorder.state === 'buffering');
  const seconds = settings?.clips.manual_clip_seconds ?? 30;
  const reason = !status?.recorder_connected
    ? 'Recorder not running'
    : buffering
      ? undefined
      : 'Start the replay buffer first';
  return (
    <Button
      variant="primary"
      size={size}
      className={cx('save-clip-btn', className)}
      disabled={!buffering}
      busy={busy}
      kbd={settings?.hotkeys.save_clip}
      title={reason ?? `Save the last ${seconds} seconds`}
      aria-describedby={undefined}
      onClick={async () => {
        setBusy(true);
        try {
          await api.saveClipNow(seconds);
        } catch (err) {
          toastError('Clip not saved', err);
        } finally {
          setBusy(false);
        }
      }}
    >
      {`Save last ${seconds} s`}
    </Button>
  );
}

export function Sidebar({ route }: { route: Route }) {
  const status = useStore(statusStore);
  const { me } = useStore(meStore);
  const uploads = (status?.uploads_active ?? 0) + (status?.uploads_queued ?? 0);
  const live = Boolean(status?.live_match);

  return (
    <nav className="sidebar" aria-label="Main">
      <ul className="nav">
        {NAV.map((item) => {
          const active = item.match.includes(route.name);
          const Icon = item.icon;
          return (
            <li key={item.label}>
              <a
                href={`#${routePath(item.to)}`}
                className={cx('nav__item', active && 'is-active')}
                aria-current={active ? 'page' : undefined}
              >
                <Icon size={18} aria-hidden className="nav__icon" />
                <span className="nav__label">{item.label}</span>
                {item.label === 'Uploads' && uploads > 0 && (
                  <span className="nav__count tabular" aria-label={`${uploads} active or queued`}>
                    {uploads}
                  </span>
                )}
                {item.label === 'Tournament' && live && <span className="nav__live">Live</span>}
              </a>
            </li>
          );
        })}
      </ul>

      <div className="sidebar__foot">
        <SaveClipButton />
        <a className="account-chip" href="#/tournament">
          {me ? (
            <>
              <span className="avatar" aria-hidden>
                {initials(me.display_name)}
              </span>
              <span className="account-chip__text">
                <span className="account-chip__name">{me.display_name}</span>
                <span className="account-chip__sub">
                  {me.csl_account?.team_name ?? (me.csl_account ? 'CSL linked' : 'No CSL account')}
                </span>
              </span>
            </>
          ) : (
            <>
              <span className="avatar avatar--empty" aria-hidden />
              <span className="account-chip__text">
                <span className="account-chip__name">Not logged in</span>
                <span className="account-chip__sub">Login with Steam for auto-clips</span>
              </span>
            </>
          )}
        </a>
      </div>
    </nav>
  );
}
