import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { PinApp } from './PinApp';

installDesktopGuard({ allowCtrlS: true, allowCtrlWheel: true });

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <PinApp />
  </React.StrictMode>,
);
