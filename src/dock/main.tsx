import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { DockApp } from './DockApp';

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <DockApp />
  </React.StrictMode>,
);
