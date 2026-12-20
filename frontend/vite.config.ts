import { defineConfig } from 'vite'
import { svelte } from '@sveltejs/vite-plugin-svelte'

// Builds into frontend/dist, which the Tauri app embeds. `npm run dev` sends
// /api to the dev server (cargo run -p mssb-editor --example dev_server).
export default defineConfig({
  plugins: [svelte()],
  base: './',
  build: { outDir: 'dist', emptyOutDir: true },
  server: { proxy: { '/api': 'http://127.0.0.1:8460' } },
})
