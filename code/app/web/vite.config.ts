import { defineConfig } from 'vite';
import wasm from 'vite-plugin-wasm';
import topLevelAwait from 'vite-plugin-top-level-await';

export default defineConfig({
    plugins: [
        wasm(),
        topLevelAwait()
    ],
    worker: {
        format: 'es'
    },
    server: {
        fs: {
            // Allow serving files from the repository root (WASM modules, test assets)
            allow: ['../../..']
        }
    }
});
