import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { SettingsApp } from './SettingsApp';

installDesktopGuard();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <SettingsApp />
  </React.StrictMode>,
);
