import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { DockApp } from './DockApp';

installDesktopGuard();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <DockApp />
  </React.StrictMode>,
);
