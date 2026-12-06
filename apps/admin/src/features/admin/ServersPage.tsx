import { useState } from 'react';
import { AlertTriangle, KeyRound, Plus, Power, RefreshCw } from 'lucide-react';
import { REGIONS, type GameServerInfo, type Region, type ServerSecret } from '../../api/contracts';
import { describeError } from '../../api/errors';
import {
  useDeactivateServer,
  useRegisterServer,
  useRotateServer,
  useServers,
} from '../../api/queries';
import { RequireAdmin } from '../../auth/RoleGate';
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

export function ServersPage() {
  return (
    <RequireAdmin>
      <ServersInner />
    </RequireAdmin>
  );
}

type Dialog =
  | { kind: 'register' }
  | { kind: 'rotate'; server: GameServerInfo }
  | { kind: 'deactivate'; server: GameServerInfo }
  | { kind: 'secret'; name: string; secret: ServerSecret; rotated: boolean };

function ServersInner() {
  const q = useServers();
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const close = () => {
    setDialog(null);
  };
  return (
    <div className="page">
      <PageHeader
        title="Game servers"
        subtitle="Rust servers authorised to send signed telemetry to CSL Capture"
        actions={
          <Button
            variant="primary"
            icon={<Plus size={14} aria-hidden />}
            onClick={() => {
              setDialog({ kind: 'register' });
            }}
          >
            Register server
          </Button>
        }
      />
      {q.isPending ? (
        <SkeletonRows rows={4} cols={6} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : q.data.length === 0 ? (
        <EmptyState
          icon={<KeyRound size={26} aria-hidden />}
          title="No game servers registered"
          hint="Register a server to receive its HMAC secret for the telemetry plugin."
        />
      ) : (
        <div className="table-wrap">
          <table className="data-table">
            <caption className="sr-only">Registered game servers</caption>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Region</th>
                <th scope="col">Status</th>
                <th scope="col">Registered (UTC)</th>
                <th scope="col">Secret rotated</th>
                <th scope="col">Last telemetry</th>
                <th scope="col">
                  <span className="sr-only">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {q.data.map((s) => (
                <tr key={s.server_id}>
                  <td>
                    <span className="cell-main">{s.name}</span>
                    <span className="sub steamid">{s.server_id}</span>
                  </td>
                  <td>{s.region.toUpperCase()}</td>
                  <td>
                    <span className={`status ${s.active ? 'status-approved' : 'status-rejected'}`}>
                      {s.active ? 'Active' : 'Deactivated'}
                    </span>
                  </td>
                  <td>{formatWhen(s.created_at)}</td>
                  <td>
                    {s.rotated_at ? formatWhen(s.rotated_at) : <span className="muted">Never</span>}
                  </td>
                  <td>
                    {s.last_seen_at ? (
                      formatRelative(s.last_seen_at)
                    ) : (
                      <span className="muted">No data yet</span>
                    )}
                  </td>
                  <td className="col-actions wide">
                    <Button
                      size="sm"
                      icon={<RefreshCw size={13} aria-hidden />}
                      disabled={!s.active}
                      onClick={() => {
                        setDialog({ kind: 'rotate', server: s });
                      }}
                    >
                      Rotate secret
                    </Button>
                    <Button
                      size="sm"
                      variant="danger"
                      icon={<Power size={13} aria-hidden />}
                      disabled={!s.active}
                      onClick={() => {
                        setDialog({ kind: 'deactivate', server: s });
                      }}
                    >
                      Deactivate
                    </Button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {dialog?.kind === 'register' ? (
        <RegisterDialog
          onClose={close}
          onDone={(name, secret) => {
            setDialog({ kind: 'secret', name, secret, rotated: false });
          }}
        />
      ) : null}
      {dialog?.kind === 'rotate' ? (
        <RotateDialog
          server={dialog.server}
          onClose={close}
          onDone={(secret) => {
            setDialog({ kind: 'secret', name: dialog.server.name, secret, rotated: true });
          }}
        />
      ) : null}
      {dialog?.kind === 'deactivate' ? (
        <DeactivateDialog server={dialog.server} onClose={close} />
      ) : null}
      {dialog?.kind === 'secret' ? (
        <SecretDialog
          name={dialog.name}
          secret={dialog.secret}
          rotated={dialog.rotated}
          onClose={close}
        />
      ) : null}
    </div>
  );
}

function RegisterDialog({
  onClose,
  onDone,
}: {
  onClose: () => void;
  onDone: (name: string, s: ServerSecret) => void;
}) {
  const register = useRegisterServer();
  const [name, setName] = useState('');
  const [region, setRegion] = useState<Region>('eu');
  return (
    <Modal title="Register game server" onClose={onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          register.mutate(
            { name: name.trim(), region },
            {
              onSuccess: (s) => {
                onDone(name.trim(), s);
              },
            },
          );
        }}
      >
        <label htmlFor="srv-name">Server name</label>
        <input
          id="srv-name"
          data-autofocus
          required
          maxLength={80}
          value={name}
          placeholder="EU-1"
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <label htmlFor="srv-region">Region</label>
        <select
          id="srv-region"
          value={region}
          onChange={(e) => {
            setRegion(e.target.value as Region);
          }}
        >
          {REGIONS.map((r) => (
            <option key={r} value={r}>
              {r.toUpperCase()}
            </option>
          ))}
        </select>
        {register.isError ? (
          <p className="field-error" role="alert">
            {describeError(register.error)}
          </p>
        ) : null}
        <div className="btn-row end">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            loading={register.isPending}
            disabled={!name.trim()}
          >
            Register
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function RotateDialog({
  server,
  onClose,
  onDone,
}: {
  server: GameServerInfo;
  onClose: () => void;
  onDone: (s: ServerSecret) => void;
}) {
  const rotate = useRotateServer();
  return (
    <Modal title={`Rotate secret for ${server.name}?`} onClose={onClose}>
      <p>
        The current secret stops working <strong>immediately</strong>. The telemetry plugin on this
        server will be rejected until you paste the new secret into its configuration.
      </p>
      {rotate.isError ? (
        <p className="field-error" role="alert">
          {describeError(rotate.error)}
        </p>
      ) : null}
      <div className="btn-row end">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button
          variant="danger"
          data-autofocus
          loading={rotate.isPending}
          onClick={() => {
            rotate.mutate(server.server_id, { onSuccess: onDone });
          }}
        >
          Rotate secret
        </Button>
      </div>
    </Modal>
  );
}

function DeactivateDialog({ server, onClose }: { server: GameServerInfo; onClose: () => void }) {
  const deactivate = useDeactivateServer();
  const toast = useToast();
  return (
    <Modal title={`Deactivate ${server.name}?`} onClose={onClose}>
      <p>Telemetry from this server will be rejected. Existing matches and clips are kept.</p>
      {deactivate.isError ? (
        <p className="field-error" role="alert">
          {describeError(deactivate.error)}
        </p>
      ) : null}
      <div className="btn-row end">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button
          variant="danger"
          data-autofocus
          loading={deactivate.isPending}
          onClick={() => {
            deactivate.mutate(server.server_id, {
              onSuccess: () => {
                toast.push('success', `${server.name} deactivated`);
                onClose();
              },
            });
          }}
        >
          Deactivate
        </Button>
      </div>
    </Modal>
  );
}

function SecretDialog({
  name,
  secret,
  rotated,
  onClose,
}: {
  name: string;
  secret: ServerSecret;
  rotated: boolean;
  onClose: () => void;
}) {
  const [saved, setSaved] = useState(false);
  return (
    <Modal
      title={rotated ? `New secret for ${name}` : `Server “${name}” registered`}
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
          <strong>This secret is shown only once.</strong> It cannot be retrieved later. Copy it
          into the telemetry plugin configuration now; if you lose it you must rotate the secret.
        </span>
      </p>
      <dl className="kv">
        <div>
          <dt>Server ID</dt>
          <dd>
            <code>{secret.server_id}</code>
          </dd>
        </div>
      </dl>
      <label className="label" htmlFor="secret-val">
        Secret (HMAC key = the exact UTF-8 text)
      </label>
      <div className="secret-row">
        <input id="secret-val" className="secret" readOnly value={secret.secret} data-autofocus />
        <CopyButton value={secret.secret} label="Copy secret" size="md" />
      </div>
      <label className="check-row">
        <input
          type="checkbox"
          checked={saved}
          onChange={(e) => {
            setSaved(e.target.checked);
          }}
        />
        I have stored this secret somewhere safe
      </label>
    </Modal>
  );
}
