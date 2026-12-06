import { useMemo } from 'react';
import { hasRole, useMe } from '../auth/AuthProvider';
import { useUsers } from '../api/queries';
import type { AdminUser } from '../api/contracts';
import { shortId } from '../lib/format';

/**
 * Resolves editor ids to names. `GET /v1/admin/users` is admin-only, so editors only see short
 * ids (gap reported: the queue DTO should carry `assigned_editor_name`).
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
    nameOf: (id: string | null | undefined): string | null =>
      id ? (map.get(id) ?? (admin && users.data ? shortId(id) : `Editor ${shortId(id)}`)) : null,
  };
}
