import { resolve } from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: 'ws',
          host,
          port: 1421,
        }
      : undefined,
  },
  build: {
    target: 'es2022',
    minify: 'esbuild',
    rollupOptions: {
      input: {
        overlay: resolve(__dirname, 'overlay.html'),
        settings: resolve(__dirname, 'settings.html'),
        selector: resolve(__dirname, 'selector.html'),
        pin: resolve(__dirname, 'pin.html'),
        ocrResult: resolve(__dirname, 'ocr-result.html'),
        dict: resolve(__dirname, 'dict.html'),
        recorder: resolve(__dirname, 'recorder.html'),
        dock: resolve(__dirname, 'dock.html'),
        toast: resolve(__dirname, 'toast.html'),
      },
    },
  },
});
