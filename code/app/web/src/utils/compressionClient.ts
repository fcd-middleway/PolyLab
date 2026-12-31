import type { CompressOptions, CompressionReport, LoadedSource, SourceFiles, StreamState } from './compressionTypes';

type Pending = { resolve: (v: any) => void; reject: (e: Error) => void; progress?: (stage: string, fraction: number) => void };

/** The operation was given up because the user asked for something else. */
export class Cancelled extends Error {}

/** Promise-based access to the compression worker. */
export class CompressionClient {
    private worker: Worker;
    private pending = new Map<number, Pending>();
    private nextId = 1;

    constructor() {
        this.worker = new Worker(new URL('../workers/compression.worker.ts', import.meta.url), { type: 'module' });
        this.worker.onmessage = (e) => {
            const { id, result, error, progress } = e.data;
            const p = this.pending.get(id);
            if (!p) return;
            if (progress) {
                p.progress?.(progress[0], progress[1]);
                return;
            }
            this.pending.delete(id);
            if (error !== undefined) p.reject(new Error(error));
            else p.resolve(result);
        };
        this.worker.onerror = (e) => {
            const error = new Error(e.message || 'The compression worker failed to start (was its WASM package built?)');
            this.pending.forEach((p) => p.reject(error));
            this.pending.clear();
        };
    }

    private call<T>(call: string, args: any[], transfer: Transferable[] = [], progress?: Pending['progress']): Promise<T> {
        return new Promise((resolve, reject) => {
            const id = this.nextId++;
            this.pending.set(id, { resolve, reject, progress });
            this.worker.postMessage({ id, call, args }, transfer);
        });
    }

    load(files: SourceFiles) { return this.call<LoadedSource>('load', [files]); }
    compress(options: CompressOptions, progress?: (stage: string, fraction: number) => void) {
        return this.call<CompressionReport & { bytes: Uint8Array }>('compress', [options], [], progress);
    }
    /** Opens a compressed file; nothing is decoded until `advance` or `seek`. */
    open(bytes: Uint8Array) { return this.call<void>('open', [bytes]); }
    /** Same, from a web address: the file arrives while it is decoded. */
    openUrl(url: string) { return this.call<void>('openUrl', [url]); }
    /** The compressed file, once it has fully arrived. */
    bytes() { return this.call<Uint8Array>('bytes', []); }
    advance(received: number, maxPackets: number, maxMs: number) { return this.call<StreamState>('advance', [received, maxPackets, maxMs]); }
    seek(level: number) { return this.call<StreamState>('seek', [level]); }
    /** Splits up to `n` vertices, stopping at the next level. */
    expand(n: number) { return this.call<StreamState>('expand', [n]); }
    /** Undoes up to `n` splits, stopping at the previous level. */
    contract(n: number) { return this.call<StreamState>('contract', [n]); }
    levelWithAtMost(vertices: number) { return this.call<number>('levelWithAtMost', [vertices]); }
    /** `[rms, max]` as fractions of the diagonal, empty when it cannot be measured. */
    error() { return this.call<number[]>('error', []); }
    exportObj() { return this.call<string>('exportObj', []); }
    /** Stops at once, whatever is running. */
    terminate() {
        this.worker.terminate();
        this.pending.forEach((p) => p.reject(new Cancelled('Cancelled')));
        this.pending.clear();
    }
    /** Frees the models. */
    dispose() { return this.call<void>('dispose', []); }
}
