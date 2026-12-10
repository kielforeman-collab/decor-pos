import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  clearScreen: false,
  plugins: [react()],
  resolve: {
    // apps/shared-themes lives outside this app, so 'react' imported
    // from there cannot resolve by walking up from the shared folder
    // (no node_modules above apps/). Point it at this app's own
    // node_modules so the shared code uses the same single React
    // copy as the app (mirrors the tsconfig paths mapping).
    alias: {
      react: decodeURIComponent(new URL('./node_modules/react', import.meta.url).pathname).replace(
        /^\/([A-Za-z]:\/)/,
        '$1',
      ),
    },
  },
  server: {
    port: 1423,
    strictPort: true,
    // The shared theme package lives outside this app
    // (apps/shared-themes) — allow the dev server to serve it.
    fs: { allow: ['..'] },
    // Dev path: the UI talks to a `rp-server edge` process on :8080.
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true,
        rewrite: (path) => path.replace(/^\/api/, ''),
      },
    },
  },
})
