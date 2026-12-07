import { Link, Route, Routes } from 'react-router-dom';
import { RoleGate } from './auth/RoleGate';
import { SignInPage } from './auth/SignInPage';
import { Shell } from './components/Shell';
import { EmptyState } from './components/ui';
import { ClipDetailPage } from './features/clip/ClipDetailPage';
import { CollectionDetailPage } from './features/collections/CollectionDetailPage';
import { CollectionsPage } from './features/collections/CollectionsPage';
import { MonitoringPage } from './features/admin/MonitoringPage';
import { ServersPage } from './features/admin/ServersPage';
import { TournamentsPage } from './features/admin/TournamentsPage';
import { UsersPage } from './features/admin/UsersPage';
import { TelemetryPage } from './features/admin/TelemetryPage';
import { QueuePage } from './features/queue/QueuePage';
import { StoragePage } from './features/storage/StoragePage';

export function App() {
  return (
    <Routes>
      <Route path="/signin" element={<SignInPage />} />
      <Route
        element={
          <RoleGate>
            <Shell />
          </RoleGate>
        }
      >
        <Route index element={<QueuePage />} />
        <Route path="clips/:id" element={<ClipDetailPage />} />
        <Route path="collections" element={<CollectionsPage />} />
        <Route path="collections/:id" element={<CollectionDetailPage />} />
        <Route path="tournaments" element={<TournamentsPage />} />
        <Route path="storage" element={<StoragePage />} />
        <Route path="users" element={<UsersPage />} />
        <Route path="servers" element={<ServersPage />} />
        <Route path="monitoring" element={<MonitoringPage />} />
        <Route path="telemetry" element={<TelemetryPage />} />
        <Route
          path="*"
          element={
            <EmptyState
              title="Page not found"
              hint="That address does not exist in the staff console."
              action={
                <Link className="btn btn-primary btn-md" to="/">
                  Back to highlights
                </Link>
              }
            />
          }
        />
      </Route>
    </Routes>
  );
}
