import { createRoot } from 'react-dom/client';
import '../index.css';
import { installDesktopGuard } from '../shared/desktopGuard';
import { TransferApp } from './TransferApp';
import './transfer.css';

installDesktopGuard();
createRoot(document.getElementById('root')!).render(<TransferApp />);
