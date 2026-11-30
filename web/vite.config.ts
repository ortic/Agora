import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

const backend = process.env.AGORA_BACKEND ?? 'http://127.0.0.1:8790'

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5200,
    proxy: { '/api': { target: backend, changeOrigin: false, ws: true } },
  },
  build: { chunkSizeWarningLimit: 1500 },
})
