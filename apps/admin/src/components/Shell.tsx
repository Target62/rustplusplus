import { NavLink, Outlet } from 'react-router-dom';
import {
  BarChart3,
  Clapperboard,
  FolderKanban,
  Layers,
  LogOut,
  Server,
  Trophy,
  Users,
} from 'lucide-react';
import { hasRole, useAuth, useMe } from '../auth/AuthProvider';

export function BrandMark({ large }: { large?: boolean }) {
  return (
    <div className={`brand${large ? ' brand-lg' : ''}`}>
      <svg viewBox="0 0 32 32" width={large ? 40 : 26} height={large ? 40 : 26} aria-hidden>
        <circle cx="16" cy="16" r="10" fill="none" stroke="var(--accent)" strokeWidth="3" />
        <circle cx="16" cy="16" r="3.4" fill="var(--accent)" />
        <path d="M16 2v6M16 24v6M2 16h6M24 16h6" stroke="var(--accent)" strokeWidth="2" />
      </svg>
      <span>
        <b>CSL</b> Capture
      </span>
    </div>
  );
}

const linkClass = ({ isActive }: { isActive: boolean }) => `nav-link${isActive ? ' active' : ''}`;

export function Shell() {
  const me = useMe();
  const { signOut } = useAuth();
  const admin = hasRole(me, 'admin');
  return (
    <div className="shell">
      <a className="skip-link" href="#main">
        Skip to content
      </a>
      <aside className="sidebar">
        <BrandMark />
        <div className="nav-label">Review</div>
        <nav aria-label="Primary">
          <NavLink to="/" end className={linkClass}>
            <Clapperboard size={16} aria-hidden /> Highlights
          </NavLink>
          <NavLink to="/collections" className={linkClass}>
            <FolderKanban size={16} aria-hidden /> Collections
          </NavLink>
          <NavLink to="/tournaments" className={linkClass}>
            <Trophy size={16} aria-hidden /> Tournaments
          </NavLink>
        </nav>
        {admin ? (
          <>
            <div className="nav-label">Administration</div>
            <nav aria-label="Administration">
              <NavLink to="/storage" className={linkClass}>
                <BarChart3 size={16} aria-hidden /> Storage
              </NavLink>
              <NavLink to="/users" className={linkClass}>
                <Users size={16} aria-hidden /> Users &amp; roles
              </NavLink>
              <NavLink to="/servers" className={linkClass}>
                <Server size={16} aria-hidden /> Game servers
              </NavLink>
            </nav>
          </>
        ) : null}
        <div className="sidebar-foot">
          {__FIXTURES__ ? (
            <div className="dev-badge" title="Mock API adapter — not real data">
              <Layers size={12} aria-hidden /> DEV FIXTURES
            </div>
          ) : null}
          <div className="usercard">
            {me.avatar_url ? (
              <img src={me.avatar_url} alt="" width={30} height={30} referrerPolicy="no-referrer" />
            ) : (
              <span className="avatar" aria-hidden>
                {me.display_name.slice(0, 1).toUpperCase()}
              </span>
            )}
            <div className="usercard-text">
              <strong>{me.display_name}</strong>
              <span>{admin ? 'Admin' : 'Editor'}</span>
            </div>
            <button
              className="icon-btn"
              onClick={() => {
                void signOut();
              }}
              aria-label="Sign out"
              title="Sign out"
            >
              <LogOut size={16} aria-hidden />
            </button>
          </div>
        </div>
      </aside>
      <main id="main" className="main" tabIndex={-1}>
        <Outlet />
      </main>
    </div>
  );
}
