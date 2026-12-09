import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { OcrResultApp } from './OcrResultApp';

installDesktopGuard();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <OcrResultApp />
  </React.StrictMode>,
);
