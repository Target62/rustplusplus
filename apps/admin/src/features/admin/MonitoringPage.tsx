import { useRef, useState } from 'react';
import { AlertTriangle, Plus, ShieldCheck, Trash2 } from 'lucide-react';
import {
  MONITORING_ACTIVE_MAX,
  MONITORING_DAYS_DEFAULT,
  MONITORING_DAYS_MAX,
  MONITORING_NAME_MAX,
  type MonitoringCredentialSummary,
} from '../../api/contracts';
import { describeError, isApiError } from '../../api/errors';
import {
  useCreateMonitoringCredential,
  useMonitoringCredentials,
  useRevokeMonitoringCredential,
} from '../../api/queries';
import { RequireAdmin } from '../../auth/RoleGate';
import { useAuth } from '../../auth/AuthProvider';
import { Modal } from '../../components/Modal';
import { useToast } from '../../components/Toasts';
import {
  Button,
  CopyButton,
  EmptyState,
  ErrorState,
  PageHeader,
  SkeletonRows,
} from '../../components/ui';
import { formatRelative, formatWhen } from '../../lib/format';

/** A credential that expires in fewer days than this is flagged (ADR-0016, runbook rotation). */
export const EXPIRY_WARN_DAYS = 14;
const DAY_MS = 86_400_000;

/** Whole days left (rounded up), or `null` once expired. */
export function daysLeft(expiresAt: number, now = Date.now()): number | null {
  const ms = expiresAt - now;
  return ms <= 0 ? null : Math.ceil(ms / DAY_MS);
}

export function MonitoringPage() {
  return (
    <RequireAdmin>
      <MonitoringInner />
    </RequireAdmin>
  );
}

type Dialog =
  | { kind: 'create' }
  | { kind: 'revoke'; credential: MonitoringCredentialSummary }
  /** `token` lives only in this state value: it is dropped when the dialog closes. */
  | { kind: 'token'; name: string; token: string };

const STATUS_LABEL = {
  active: 'Active',
  expired: 'Expired',
  revoked: 'Revoked',
  unknown: 'Unknown',
} as const;
const STATUS_CLASS = {
  active: 'status-approved',
  expired: 'status-pending',
  revoked: 'status-rejected',
  unknown: 'status-unknown',
} as const;

function MonitoringInner() {
  const q = useMonitoringCredentials();
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const close = () => {
    setDialog(null);
  };
  return (
    <div className="page">
      <PageHeader
        title="Monitoring credentials"
        subtitle="Read-only secrets for alert pollers"
        actions={
          <Button
            variant="primary"
            icon={<Plus size={14} aria-hidden />}
            onClick={() => {
              setDialog({ kind: 'create' });
            }}
          >
            Create credential
          </Button>
        }
      />
      <p className="muted">
        A monitoring credential can read only the two monitor endpoints (storage health and
        telemetry engine stats): aggregate data, no personal data. It cannot do anything else.
      </p>
      {q.isPending ? (
        <SkeletonRows rows={3} cols={6} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : q.data.length === 0 ? (
        <EmptyState
          icon={<ShieldCheck size={26} aria-hidden />}
          title="No monitoring credentials"
          hint="Create one for the alert poller instead of giving it a staff session."
        />
      ) : (
        <div className="table-wrap">
          <table className="data-table">
            <caption className="sr-only">Monitoring credentials, newest first</caption>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Status</th>
                <th scope="col">Created (UTC)</th>
                <th scope="col">Expires</th>
                <th scope="col">Last used</th>
                <th scope="col">
                  <span className="sr-only">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {q.data.map((c) => (
                <CredentialRow
                  key={c.id}
                  c={c}
                  now={q.dataUpdatedAt}
                  onRevoke={() => {
                    setDialog({ kind: 'revoke', credential: c });
                  }}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {dialog?.kind === 'create' ? (
        <CreateDialog
          onClose={close}
          onCreated={(name, token) => {
            setDialog({ kind: 'token', name, token });
          }}
        />
      ) : null}
      {dialog?.kind === 'revoke' ? (
        <RevokeDialog credential={dialog.credential} onClose={close} />
      ) : null}
      {dialog?.kind === 'token' ? (
        <TokenDialog name={dialog.name} token={dialog.token} onClose={close} />
      ) : null}
    </div>
  );
}

function CredentialRow({
  c,
  now,
  onRevoke,
}: {
  c: MonitoringCredentialSummary;
  /** Time the list was fetched (keeps render pure). */
  now: number;
  onRevoke: () => void;
}) {
  const left = daysLeft(c.expires_at, now);
  const warn = c.status === 'active' && left !== null && left < EXPIRY_WARN_DAYS;
  return (
    <tr>
      <td>
        <span className="cell-main">{c.name}</span>
      </td>
      <td>
        <span className={`status ${STATUS_CLASS[c.status]}`}>{STATUS_LABEL[c.status]}</span>
      </td>
      <td>
        {formatWhen(c.created_at)}
        <span className="sub">
          {c.created_by === null || c.created_by === undefined
            ? 'by a deleted account'
            : `by ${c.created_by_name ?? c.created_by}`}
        </span>
      </td>
      <td>
        {formatWhen(c.expires_at)}
        {c.status === 'active' && left !== null ? (
          warn ? (
            <span className="sub" role="status">
              <AlertTriangle size={12} aria-hidden />{' '}
              {`in ${left} ${left === 1 ? 'day' : 'days'}: rotate soon`}
            </span>
          ) : (
            <span className="sub">in {left} days</span>
          )
        ) : null}
      </td>
      <td>
        {c.last_used_at ? (
          <>
            {formatRelative(c.last_used_at, now)}
            {c.last_used_ip ? <span className="sub steamid">{c.last_used_ip}</span> : null}
          </>
        ) : (
          <span className="muted">Never</span>
        )}
      </td>
      <td className="col-actions">
        {c.status === 'active' ? (
          <Button
            size="sm"
            variant="danger"
            icon={<Trash2 size={13} aria-hidden />}
            aria-label={`Revoke ${c.name}`}
            onClick={onRevoke}
          >
            Revoke
          </Button>
        ) : null}
      </td>
    </tr>
  );
}

function RevokeDialog({
  credential,
  onClose,
}: {
  credential: MonitoringCredentialSummary;
  onClose: () => void;
}) {
  const revoke = useRevokeMonitoringCredential();
  const toast = useToast();
  return (
    <Modal title={`Revoke “${credential.name}”?`} onClose={onClose}>
      <p>
        The credential stops working <strong>immediately</strong>: the next request that uses it is
        rejected. Anything still polling with it will fail until it gets a new one. This cannot be
        undone.
      </p>
      {revoke.isError ? (
        <p className="field-error" role="alert">
          {describeError(revoke.error)}
        </p>
      ) : null}
      <div className="btn-row end">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button
          variant="danger"
          data-autofocus
          loading={revoke.isPending}
          onClick={() => {
            revoke.mutate(credential.id, {
              onSuccess: () => {
                toast.push('success', `${credential.name} revoked`);
                onClose();
              },
            });
          }}
        >
          Revoke
        </Button>
      </div>
    </Modal>
  );
}

function CreateDialog({
  onClose,
  onCreated,
}: {
  onClose: () => void;
  onCreated: (name: string, token: string) => void;
}) {
  const { signOut } = useAuth();
  const [name, setName] = useState('');
  const [days, setDays] = useState(String(MONITORING_DAYS_DEFAULT));
  // The token goes straight to the parent's dialog state; the mutation never holds it.
  const pendingName = useRef('');
  const create = useCreateMonitoringCredential((token) => {
    onCreated(pendingName.current, token);
  });

  const trimmed = name.trim();
  const nameChars = Array.from(trimmed).length;
  const dayCount = Number(days);
  const nameError =
    nameChars > MONITORING_NAME_MAX
      ? `Name must be at most ${MONITORING_NAME_MAX} characters.`
      : null;
  const daysValid = Number.isInteger(dayCount) && dayCount >= 1 && dayCount <= MONITORING_DAYS_MAX;
  const daysError = daysValid
    ? null
    : `Lifetime must be a whole number from 1 to ${MONITORING_DAYS_MAX} days.`;

  const err = create.isError ? create.error : null;
  const serverField = isApiError(err) && err.errorCode === 'validation_failed' ? err.field : null;
  const reauth = isApiError(err) && err.errorCode === 'reauth_required';
  const conflict = isApiError(err) && err.status === 409;
  const serverNameError = serverField === 'name' ? describeError(err) : null;
  const serverDaysError = serverField === 'expires_in_days' ? describeError(err) : null;
  const formError =
    err && !serverNameError && !serverDaysError && !reauth
      ? conflict
        ? `${MONITORING_ACTIVE_MAX} active credentials: revoke one first.`
        : describeError(err)
      : null;
  const shownNameError = nameError ?? serverNameError;
  const shownDaysError = daysError ?? serverDaysError;

  return (
    <Modal title="Create monitoring credential" onClose={onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (!trimmed || nameError || daysError) return;
          pendingName.current = trimmed;
          create.mutate({
            name: trimmed,
            ...(dayCount === MONITORING_DAYS_DEFAULT ? {} : { expires_in_days: dayCount }),
          });
        }}
      >
        <label htmlFor="mon-name">Name</label>
        <input
          id="mon-name"
          data-autofocus
          required
          value={name}
          placeholder="alerts poller (cron on ops-1)"
          aria-invalid={shownNameError ? true : undefined}
          aria-describedby={shownNameError ? 'mon-name-err' : undefined}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        {shownNameError ? (
          <p id="mon-name-err" className="field-error" role="alert">
            {shownNameError}
          </p>
        ) : null}
        <label htmlFor="mon-days">Lifetime (days)</label>
        <input
          id="mon-days"
          type="number"
          required
          min={1}
          max={MONITORING_DAYS_MAX}
          step={1}
          value={days}
          aria-invalid={shownDaysError ? true : undefined}
          aria-describedby={shownDaysError ? 'mon-days-err' : 'mon-days-hint'}
          onChange={(e) => {
            setDays(e.target.value);
          }}
        />
        {shownDaysError ? (
          <p id="mon-days-err" className="field-error" role="alert">
            {shownDaysError}
          </p>
        ) : (
          <p id="mon-days-hint" className="muted">
            1 to {MONITORING_DAYS_MAX} days. There is no renewal: to rotate, create a new one and
            revoke the old one.
          </p>
        )}
        {reauth ? (
          <div className="warning-box" role="alert">
            <AlertTriangle size={16} aria-hidden />
            <span>
              Creating a credential needs a recent sign-in. Sign in again, then create it.{' '}
              <Button
                size="sm"
                onClick={() => {
                  void signOut();
                }}
              >
                Sign in again
              </Button>
            </span>
          </div>
        ) : null}
        {formError ? (
          <p className="field-error" role="alert">
            {formError}
          </p>
        ) : null}
        <div className="btn-row end">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            loading={create.isPending}
            disabled={!trimmed || !!nameError || !!daysError}
          >
            Create
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function TokenDialog({
  name,
  token,
  onClose,
}: {
  name: string;
  token: string;
  onClose: () => void;
}) {
  const [saved, setSaved] = useState(false);
  return (
    <Modal
      title={`Credential “${name}” created`}
      onClose={onClose}
      dismissible={false}
      footer={
        <Button variant="primary" disabled={!saved} onClick={onClose}>
          Done
        </Button>
      }
    >
      <p className="warning-box" role="alert">
        <AlertTriangle size={16} aria-hidden />
        <span>
          <strong>Store it in your secret store now; it can&apos;t be shown again.</strong> Only a
          hash is kept on the server. If you lose it, revoke this credential and create a new one.
        </span>
      </p>
      <label className="label" htmlFor="mon-token">
        Token (send as <code>Authorization: Bearer …</code>)
      </label>
      <div className="secret-row">
        <input id="mon-token" className="secret" readOnly value={token} data-autofocus />
        <CopyButton value={token} label="Copy token" size="md" />
      </div>
      <label className="check-row">
        <input
          type="checkbox"
          checked={saved}
          onChange={(e) => {
            setSaved(e.target.checked);
          }}
        />
        I have stored this token in a secret store
      </label>
    </Modal>
  );
}
