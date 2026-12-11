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
    watch: {
      // Rust 端由 Tauri 自己监听。跳过构建产物和本地数据，避免 Vite 在 Windows 上被大量文件事件拖住。
      ignored: [
        '**/src-tauri/**',
        '**/models/**',
        '**/recordings/**',
        '**/screenshots/**',
      ],
    },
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
      output: {
        // 便签用的 Tiptap/ProseMirror 体积接近 1MB，单独成块可避免单块过大：
        // 既让首屏其它窗口不必加载编辑器，也规避 esbuild 在 Windows 上处理超大输入时的临时文件问题。
        manualChunks(id) {
          if (id.includes('prosemirror')) return 'prosemirror';
          if (id.includes('@tiptap')) return 'tiptap';
          return undefined;
        },
      },
      input: {
        overlay: resolve(__dirname, 'overlay.html'),
        settings: resolve(__dirname, 'settings.html'),
        selector: resolve(__dirname, 'selector.html'),
        picker: resolve(__dirname, 'picker.html'),
        pin: resolve(__dirname, 'pin.html'),
        ocrResult: resolve(__dirname, 'ocr-result.html'),
        dict: resolve(__dirname, 'dict.html'),
        recorder: resolve(__dirname, 'recorder.html'),
        dock: resolve(__dirname, 'dock.html'),
        toast: resolve(__dirname, 'toast.html'),
        note: resolve(__dirname, 'note.html'),
        transfer: resolve(__dirname, 'transfer.html'),
      },
    },
  },
});
