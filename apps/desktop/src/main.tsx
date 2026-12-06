import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { setTransport } from './lib/api';
import { installMotionGate } from './lib/motion';
import { createTransport } from './lib/transport';
import { connectApp } from './state/app';
import './styles/csl-tokens.css';
import './styles/fonts.css';
import './styles/tokens.css';
import './styles/base.css';
import './styles/layout.css';
import './styles/components.css';
import './styles/screens.css';

async function boot(): Promise<void> {
  const transport = await createTransport();
  setTransport(transport);
  installMotionGate(transport.window);
  const el = document.getElementById('root');
  if (!el) throw new Error('#root missing');
  createRoot(el).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
  if (transport.kind !== 'unavailable') await connectApp();
}

void boot();
