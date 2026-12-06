import type { ReactNode } from 'react';
import { Navigate, useLocation } from 'react-router-dom';
import { Lock, LogOut } from 'lucide-react';
import { Button, ErrorState, LoadingBlock } from '../components/ui';
import { hasRole, useAuth } from './AuthProvider';

/**
 * Gate for the whole console: signed-in AND editor/admin. Players (or any other role set)
 * get the access-denied page; signed-out users go to the sign-in screen.
 */
export function RoleGate({ children }: { children: ReactNode }) {
  const { state, retry, signOut } = useAuth();
  const loc = useLocation();
  if (state.status === 'loading') {
    return (
      <div className="fullpage">
        <LoadingBlock label="Restoring session…" />
      </div>
    );
  }
  if (state.status === 'error') {
    return (
      <div className="fullpage">
        <ErrorState
          error={new Error(state.message)}
          onRetry={retry}
          title="Could not load your session"
        />
      </div>
    );
  }
  if (state.status === 'signed_out') {
    return <Navigate to="/signin" replace state={{ from: loc.pathname + loc.search }} />;
  }
  if (!hasRole(state.me, 'editor')) {
    return (
      <div className="fullpage">
        <AccessDenied
          name={state.me.display_name}
          onSignOut={() => {
            void signOut();
          }}
        />
      </div>
    );
  }
  return <>{children}</>;
}

export function AccessDenied({ name, onSignOut }: { name: string; onSignOut: () => void }) {
  return (
    <div className="state-block access-denied" role="alert">
      <span className="state-icon">
        <Lock size={28} aria-hidden />
      </span>
      <h1>Access denied</h1>
      <p>
        <strong>{name}</strong> does not have the <code>editor</code> or <code>admin</code> role.
        The CSL Capture staff console is restricted to tournament staff. Ask a CSL admin to grant
        you access, then sign in again.
      </p>
      <Button icon={<LogOut size={14} aria-hidden />} onClick={onSignOut}>
        Sign out
      </Button>
    </div>
  );
}

/** In-shell gate for admin-only pages (editors see a forbidden notice, not a blank screen). */
export function RequireAdmin({ children }: { children: ReactNode }) {
  const { state } = useAuth();
  if (state.status !== 'signed_in' || !hasRole(state.me, 'admin')) {
    return (
      <div className="state-block" role="alert">
        <span className="state-icon">
          <Lock size={26} aria-hidden />
        </span>
        <h2>Admin role required</h2>
        <p>This page is only available to CSL admins.</p>
      </div>
    );
  }
  return <>{children}</>;
}
