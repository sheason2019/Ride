import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { installNativeContextMenuGuard } from '@ride/sdk';
import './i18n';
import './index.css';
import { App } from './App';

installNativeContextMenuGuard();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
