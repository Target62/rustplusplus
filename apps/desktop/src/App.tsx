import { MonitorX } from 'lucide-react';
import { useEffect, useRef } from 'react';
import { FirstRun } from './components/FirstRun';
import { Mark } from './components/Logo';
import { Sidebar } from './components/Sidebar';
import { TitleBar } from './components/TitleBar';
import { Toaster } from './components/Toaster';
import { getTransport } from './lib/api';
import { useRoute, type Route } from './router';
import { ClipViewer } from './screens/ClipViewer';
import { Home } from './screens/Home';
import { Library } from './screens/Library';
import { Settings } from './screens/Settings';
import { Tournament } from './screens/Tournament';
import { Uploads } from './screens/Uploads';

function Screen({ route }: { route: Route }) {
  switch (route.name) {
    case 'home':
      return <Home />;
    case 'clips':
      return <Library />;
    case 'clip':
      return <ClipViewer id={route.id} />;
    case 'tournament':
      return <Tournament />;
    case 'uploads':
      return <Uploads />;
    case 'settings':
      return <Settings section={route.section} />;
  }
}

function routeKey(route: Route): string {
  return route.name === 'clip' ? `clip:${route.id}` : route.name;
}

export function App() {
  const route = useRoute();
  const main = useRef<HTMLElement>(null);
  const key = routeKey(route);
  const first = useRef(true);

  // On navigation: reset scroll and move focus to the new page for keyboard/screen-reader users.
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    const el = main.current;
    if (!el) return;
    el.scrollTop = 0;
    el.focus({ preventScroll: true });
  }, [key]);

  if (getTransport().kind === 'unavailable') {
    return (
      <div className="standalone">
        <Mark size={48} />
        <MonitorX size={20} aria-hidden />
        <h1 className="display">Open CSL Capture from the desktop app</h1>
        <p className="muted">This interface only works inside the CSL Capture application.</p>
      </div>
    );
  }

  return (
    <div className="app">
      <button type="button" className="skip-link" onClick={() => main.current?.focus()}>
        Skip to content
      </button>
      <TitleBar />
      <div className="app__body">
        <Sidebar route={route} />
        <main ref={main} id="main" className="main" tabIndex={-1}>
          <Screen route={route} />
        </main>
      </div>
      <Toaster />
      <FirstRun />
    </div>
  );
}
