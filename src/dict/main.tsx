import React from 'react';
import ReactDOM from 'react-dom/client';
import '../index.css';
import { DictApp } from './DictApp';

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <DictApp />
  </React.StrictMode>,
);
