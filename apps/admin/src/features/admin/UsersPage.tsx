import { useEffect, useState } from 'react';
import { Save } from 'lucide-react';
import type { AdminUser, Role } from '../../api/contracts';
import { describeError } from '../../api/errors';
import { useSetRoles, useUsers } from '../../api/queries';
import { RequireAdmin } from '../../auth/RoleGate';
import { useMe } from '../../auth/AuthProvider';
import { useToast } from '../../components/Toasts';
import { Button, EmptyState, ErrorState, PageHeader, SkeletonRows } from '../../components/ui';
import { formatWhen } from '../../lib/format';

export function UsersPage() {
  return (
    <RequireAdmin>
      <UsersInner />
    </RequireAdmin>
  );
}

function UsersInner() {
  const [text, setText] = useState('');
  const [query, setQuery] = useState('');
  useEffect(() => {
    const t = setTimeout(() => {
      setQuery(text.trim());
    }, 300);
    return () => {
      clearTimeout(t);
    };
  }, [text]);
  const q = useUsers(query);
  return (
    <div className="page">
      <PageHeader
        title="Users & roles"
        subtitle="Grant editor or admin access. Players keep the implicit player role."
      />
      <div className="toolbar">
        <div className="field">
          <label htmlFor="user-q">Search users</label>
          <input
            id="user-q"
            type="search"
            value={text}
            placeholder="Name or SteamID64"
            autoComplete="off"
            onChange={(e) => {
              setText(e.target.value);
            }}
          />
        </div>
      </div>
      {q.isPending ? (
        <SkeletonRows rows={8} cols={5} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : q.data.items.length === 0 ? (
        <EmptyState
          title="No users found"
          hint="Users appear after their first Login with Steam."
        />
      ) : (
        <div className="table-wrap">
          <table className="data-table">
            <caption className="sr-only">Users and roles</caption>
            <thead>
              <tr>
                <th scope="col">User</th>
                <th scope="col">SteamID64</th>
                <th scope="col">Last login (UTC)</th>
                <th scope="col">Editor</th>
                <th scope="col">Admin</th>
                <th scope="col">
                  <span className="sr-only">Save</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {q.data.items.map((u) => (
                <UserRow key={`${u.user_id}:${u.roles.join(',')}`} user={u} />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function UserRow({ user }: { user: AdminUser }) {
  const me = useMe();
  const toast = useToast();
  const setRoles = useSetRoles();
  const [editor, setEditor] = useState(user.roles.includes('editor'));
  const [admin, setAdmin] = useState(user.roles.includes('admin'));
  const initialEditor = user.roles.includes('editor');
  const initialAdmin = user.roles.includes('admin');
  const dirty = editor !== initialEditor || admin !== initialAdmin;
  const self = user.user_id === me.user_id;

  return (
    <tr>
      <td>
        <span className="cell-main">{user.display_name}</span>
        {self ? <span className="sub">You</span> : null}
      </td>
      <td className="steamid">{user.steam_id}</td>
      <td>{formatWhen(user.last_login_at)}</td>
      <td>
        <input
          type="checkbox"
          className="check"
          checked={editor || admin}
          disabled={admin}
          aria-label={`${user.display_name} is editor`}
          onChange={(e) => {
            setEditor(e.target.checked);
          }}
        />
      </td>
      <td>
        <input
          type="checkbox"
          className="check"
          checked={admin}
          disabled={self}
          title={self ? 'You cannot remove your own admin role' : undefined}
          aria-label={`${user.display_name} is admin`}
          onChange={(e) => {
            setAdmin(e.target.checked);
          }}
        />
      </td>
      <td className="col-actions">
        <Button
          size="sm"
          icon={<Save size={13} aria-hidden />}
          disabled={!dirty}
          loading={setRoles.isPending}
          onClick={() => {
            const roles: Role[] = ['player'];
            if (editor || admin) roles.push('editor');
            if (admin) roles.push('admin');
            setRoles.mutate(
              { userId: user.user_id, roles },
              {
                onSuccess: () => {
                  toast.push('success', `Roles updated for ${user.display_name}`);
                },
                onError: (e) => {
                  toast.push('error', describeError(e));
                },
              },
            );
          }}
        >
          Save
        </Button>
      </td>
    </tr>
  );
}
