import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { OverlayApp } from './OverlayApp';

installDesktopGuard();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <OverlayApp />
  </React.StrictMode>,
);
