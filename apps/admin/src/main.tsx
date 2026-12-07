import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { BrowserRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import './styles/fonts.css';
import './styles/csl-tokens.css';
import './styles/tokens.css';
import './styles/base.css';
import './styles/components.css';
import './styles/pages.css';
import { App } from './App';
import { ApiProvider } from './api/ApiContext';
import { ApiClient } from './api/client';
import { isApiError } from './api/errors';
import { browserCoordination } from './api/refreshCoordination';
import { Session } from './api/session';
import { AuthProvider } from './auth/AuthProvider';
import { ToastProvider } from './components/Toasts';

async function boot() {
  let fetchImpl: typeof fetch | undefined;
  if (__FIXTURES__) {
    // Dev only: compiled out of production builds (see vite.config.ts `define`).
    fetchImpl = (await import('./fixtures/adapter')).fixtureFetch;
  }
  const client = new ApiClient({
    baseUrl: import.meta.env.VITE_API_BASE_URL ?? '',
    session: new Session(undefined, undefined, browserCoordination()),
    fetchImpl,
  });
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 15_000,
        refetchOnWindowFocus: false,
        retry: (count, e) => !(isApiError(e) && e.status >= 400 && e.status < 500) && count < 2,
      },
    },
  });
  const rootEl = document.getElementById('root');
  if (!rootEl) throw new Error('missing #root');
  createRoot(rootEl).render(
    <StrictMode>
      <ApiProvider client={client}>
        <QueryClientProvider client={queryClient}>
          <BrowserRouter basename={import.meta.env.BASE_URL.replace(/\/$/, '')}>
            <ToastProvider>
              <AuthProvider>
                <App />
              </AuthProvider>
            </ToastProvider>
          </BrowserRouter>
        </QueryClientProvider>
      </ApiProvider>
    </StrictMode>,
  );
}

void boot();
