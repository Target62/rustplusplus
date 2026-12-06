import { useMemo } from 'react';
import { hasRole, useMe } from '../auth/AuthProvider';
import { useUsers } from '../api/queries';
import type { AdminUser } from '../api/contracts';
import { shortId } from '../lib/format';

/**
 * Resolves editor ids to names. The queue DTO carries `assigned_editor_name` (readable by editors);
 * `GET /v1/admin/users` (admin-only) is the fallback for older backends and the editor picker.
 */
export function useAssigneeNames() {
  const me = useMe();
  const admin = hasRole(me, 'admin');
  const users = useUsers('', admin);
  const map = useMemo(() => {
    const m = new Map<string, string>();
    for (const u of users.data?.items ?? []) m.set(u.user_id, u.display_name);
    return m;
  }, [users.data]);
  const editors: AdminUser[] = useMemo(
    () =>
      (users.data?.items ?? []).filter(
        (u) => u.roles.includes('editor') || u.roles.includes('admin'),
      ),
    [users.data],
  );
  return {
    editors,
    canResolve: admin,
    /** Server-provided `assigned_editor_name` wins; then the admin user list; then a short id. */
    nameOf: (id: string | null | undefined, serverName?: string | null): string | null =>
      id
        ? serverName || map.get(id) || (admin && users.data ? shortId(id) : `Editor ${shortId(id)}`)
        : null,
  };
}
