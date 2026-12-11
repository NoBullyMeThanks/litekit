import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { PickerApp } from './PickerApp';

installDesktopGuard();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <PickerApp />
  </React.StrictMode>,
);
