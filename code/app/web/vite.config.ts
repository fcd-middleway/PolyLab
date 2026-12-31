import { defineConfig } from 'vite';
import wasm from 'vite-plugin-wasm';
import topLevelAwait from 'vite-plugin-top-level-await';

export default defineConfig({
    plugins: [
        wasm(),
        topLevelAwait()
    ],
    build: {
        // Small files stay files: some hosts block reading `data:` addresses
        assetsInlineLimit: 0,
        rollupOptions: {
            output: {
                // No spaces in the addresses of assets: some hosts refuse them
                assetFileNames: 'assets/[hash]-[name][extname]',
                sanitizeFileName: (name) => name.replace(/[^\w.-]+/g, '-'),
            }
        }
    },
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
