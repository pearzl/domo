import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// DOMO 前端构建配置：同源 /api 请求在开发时由 Vite 代理到本地 Rust 服务。
export default defineConfig({
  base: './',
  plugins: [react()],
  server: {
    port: 5173,
    strictPort: false,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:4310',
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
  },
});
