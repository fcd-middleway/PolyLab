/**
 * Compression Project
 *
 * Progressive compression of any surface mesh, with its textures, and streaming of the
 * compressed file: the model appears at once and sharpens as bytes arrive.
 *
 * Pipeline stages:
 * 1. Load: OBJ (with MTL and images), or a compressed PLYC file
 * 2. Pre-process: cleaning and topology report
 * 3. Compress: progressive coding
 * 4. Stream: progressive decoding
 * 5. Export: compressed file, or the displayed level as OBJ
 *
 * The codec runs in a Web Worker (see CompressionClient).
 */

import { BaseProject } from '../core/BaseProject';
import type { ProjectConfig } from '../core/types';
import type { ScenePanel } from '../components/ScenePanel';
import type { PropertiesPanel } from '../components/PropertiesPanel';
import type { StatusBar } from '../components/StatusBar';
import { CompressionPipelineBanner } from '../components/CompressionPipelineBanner';
import type { BatchTestResult } from '../components/CompressionPipelineBanner';
import { CompressionPlayer } from '../components/CompressionPlayer';
import { CompressionStageParameters } from '../components/CompressionStageParameters';
import { Cancelled, CompressionClient, OutOfMemory } from '../utils/compressionClient';
import type { CompressionReport, LoadedSource, StreamState } from '../utils/compressionTypes';
import { deleteFile, listFiles, readFile, saveFile } from '../utils/compressedLibrary';
import { EXAMPLES } from '../utils/exampleMeshes';
import { ViewerModel } from '../utils/viewerModel';
import { escapeHtml, formatBytes, formatDuration } from '../utils/format';
import { meshLogger } from '../utils/logger';

/** Compression takes about 700 bytes per vertex, and WASM stops at 4 GB. */
const BROWSER_VERTICES = 5_500_000;

/** Repository meshes used by the batch test, loaded on demand. */
const TEST_ASSETS = import.meta.glob('../../../../../test-assets/compression/**/*.obj', { query: '?raw', import: 'default' }) as Record<string, () => Promise<string>>;

const ORIGINAL_ID = 'compression-original';
const DECODED_ID = 'compression-decoded';
const FRAME_MS = 40;

type Source = { name: string; bytes: number; loadMs: number } & Pick<LoadedSource, 'info' | 'missing' | 'size' | 'preview'>;
type ViewMode = 'result' | 'original' | 'compare';

const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

export class CompressionProject extends BaseProject {
    private scenePanel: ScenePanel | null = null;
    private detailsPanel: PropertiesPanel | null = null;
    private statusBar: StatusBar | null = null;
    private banner: CompressionPipelineBanner | null = null;
    private parameters: CompressionStageParameters | null = null;
    private player: CompressionPlayer | null = null;
    private statsElement = document.createElement('div');

    private client: CompressionClient | null = null;
    private original: ViewerModel | null = null;
    private decoded: ViewerModel | null = null;

    private source: Source | null = null;
    /** The bytes stay in the worker when the file comes from a web address. */
    private file: { name: string; bytes: Uint8Array | null; remote: boolean } | null = null;
    private report: (CompressionReport & { ms: number }) | null = null;
    private stream: StreamState | null = null;
    /** `[rms, max]` of the displayed level. */
    private error: number[] = [];
    private viewMode: ViewMode = 'result';

    private busy = false;
    private running: Promise<unknown> = Promise.resolve();
    /** Number of the last model asked for: slower requests made before it are dropped. */
    private request = 0;
    /** Time spent receiving the file since it was streamed from the start. */
    private receiving: number | null = null;
    private playing: Promise<void> | null = null;
    private stopRequested = false;
    private seekTarget: number | null = null;
    private seeking: Promise<void> | null = null;
    private errorTimer = 0;
    private stepping = false;
    private statsTime = 0;
    private partsOpen = false;

    getId(): string {
        return 'compression';
    }

    getName(): string {
        return 'Mesh Compression';
    }

    getConfig(): ProjectConfig {
        return {
            name: 'Mesh Compression',
            icon: '📦',

            fileCallbacks: {
                onLoad: async (content, filename) => { this.request++; await this.openFiles([new File([content], filename)]); },
                onError: (error) => this.setStatus(`❌ ${messageOf(error)}`),
                onFiles: (files) => { this.request++; return this.openFiles(files); },
                accept: '.obj,.mtl,.plyc,.png,.jpg,.jpeg,.webp,.bmp'
            },

            // NOTE: viewCallbacks are now configured globally in UIManager.setViewer()
            // No need to configure them per-project anymore!

            toolbarActions: [
                {
                    id: 'simplify-mesh',
                    icon: '⚡',
                    tooltip: 'Simplify Mesh',
                    action: () => { void this.simplify(); }
                },
                {
                    id: 'reset-mesh',
                    icon: '🔄',
                    tooltip: 'Reset Mesh',
                    action: () => { void this.seek(Infinity); }
                }
            ],

            layoutActions: [
                { id: 'normal-view', icon: '🎬', tooltip: 'Result', action: () => this.setViewMode('result') },
                { id: 'original-view', icon: '🔺', tooltip: 'Original', action: () => this.setViewMode('original') },
                { id: 'compare-view', icon: '⚖️', tooltip: 'Compare', action: () => this.setViewMode('compare') }
            ],

            panels: [
                { id: 'mesh-list', title: 'Scenes', position: 'left', component: null },
                { id: 'compression-details', title: 'Properties', position: 'right', component: null }
            ]
        };
    }

    /**
     * Set UI components (called by main.ts after project creation)
     */
    setUIComponents(scenePanel: ScenePanel, detailsPanel: PropertiesPanel, statusBar: StatusBar): void {
        this.scenePanel = scenePanel;
        this.detailsPanel = detailsPanel;
        this.statusBar = statusBar;

        this.parameters = new CompressionStageParameters({
            onExample: (id) => { void this.loadExample(id); },
            onOpenStored: (name) => { void this.openStored(name); },
            onOpenUrl: (url) => { void this.openUrl(url); },
            onDeleteStored: (name) => { void deleteFile(name).then(() => this.refreshLibrary()); }
        });
        this.parameters.showStage('load');
        this.statsElement.className = 'compression-stats-container';
        this.statsElement.addEventListener('click', (e) => {
            const button = (e.target as HTMLElement).closest<HTMLElement>('[data-part]');
            if (button) this.framePart(Number(button.dataset.part));
        });
        this.statsElement.addEventListener('toggle', (e) => {
            this.partsOpen = (e.target as HTMLDetailsElement).open;
        }, true);

        this.player = new CompressionPlayer({
            onPlayPause: () => { void (this.playing ? this.stop() : this.play()); },
            onStep: (direction) => { void this.step(direction); },
            onSeek: (packets) => { this.receiving = null; void this.seek(packets); }
        });

        this.banner = new CompressionPipelineBanner();
        this.banner.element.appendChild(this.player.element);
        this.banner.onStageSelect((stageId) => {
            this.parameters?.showStage(stageId);
            this.showProperties();
        });
        this.banner.onExecute(() => {
            const stageId = this.banner?.getSelectedStageId();
            if (stageId) void this.executeStage(stageId);
        });
        this.banner.onExecuteAll(() => { void this.executeAllStages(); });
        this.banner.onBatchTest(() => { void this.runBatchTest(); });
        this.banner.onExample((id) => { void this.loadExample(id); });
    }

    async init(viewer: any): Promise<void> {
        this.viewer = viewer;
        this.client ??= new CompressionClient();
        this.original = new ViewerModel(viewer, ORIGINAL_ID);
        this.decoded = new ViewerModel(viewer, DECODED_ID);
        this.viewMode = 'result';

        this.scenePanel?.setVisibilityCallback((id, visible) => {
            if (id === ORIGINAL_ID) this.original?.setVisible(visible);
            else if (id === DECODED_ID) this.decoded?.setVisible(visible);
            else viewer.set_mesh_visibility(id, visible);
        });
    }

    update(_deltaTime: number): void {
        // Streaming runs at its own pace, see play()
    }

    cleanup(): void {
        void this.stop();
        this.clearModels();
        void this.client?.dispose();
    }

    onActivate(): void {
        this.setStatus('📦 Mesh Compression - Load a mesh or a compressed file');
        void this.refreshLibrary();

        // The banner container is shared with Perlin
        const container = document.getElementById('terrain-banner-container');
        if (container && this.banner) container.replaceChildren(this.banner.element);

        this.showProperties();
    }

    /** Puts the settings and measures of this module in the right panel, and opens it. */
    private showProperties(): void {
        const panel = this.detailsPanel?.element.querySelector('.panel-content');
        if (!panel || !this.parameters || !this.banner?.element.isConnected) return;
        if (this.parameters.element.parentElement !== panel) panel.replaceChildren(this.parameters.element, this.statsElement);
        if (this.detailsPanel!.isCollapsedState()) this.detailsPanel!.toggle();
    }

    onDeactivate(): void {
        document.getElementById('terrain-banner-container')?.replaceChildren();
        this.detailsPanel?.element.querySelector('.panel-content')?.replaceChildren();
    }

    // ========================
    // Loading
    // ========================

    protected async onMeshFileLoaded(content: string, filename: string): Promise<void> {
        await this.openFiles([new File([content], filename)]);
    }

    /** Takes an OBJ with its MTL and images, a compressed file, or both to compare them. */
    private async openFiles(files: File[], example: string | null = null): Promise<void> {
        const ending = (...extensions: string[]) => files.filter((f) => extensions.some((e) => f.name.toLowerCase().endsWith(e)));
        const obj = ending('.obj')[0];
        const compressed = ending('.plyc')[0];
        if (!obj && !compressed) {
            this.setStatus('❌ Select an OBJ file (with its MTL and images) or a PLYC file');
            return;
        }
        await this.cancel();
        const done = await this.exclusive('load', async () => {
            this.clearModels();
            this.banner?.setExample(example);
            if (obj) {
                const start = performance.now();
                this.setStatus(`Loading ${obj.name}...`);
                const images = ending('.png', '.jpg', '.jpeg', '.webp', '.bmp');
                const loaded = await this.client!.load({
                    obj,
                    mtls: await Promise.all(ending('.mtl').map((f) => f.text())),
                    images: images.map((f) => ({ name: f.name, blob: f }))
                }, (stage, fraction) => this.setStatus(stage === 'read' ? `📂 Reading ${obj.name}... ${Math.round(fraction * 100)}%` : `🔍 Analysing ${obj.name}...`));
                const { parts, textures, textureBytes, info, missing, size, preview } = loaded;
                this.source = { name: obj.name, bytes: obj.size + textureBytes, info, missing, size, preview, loadMs: performance.now() - start };
                textures.forEach((t) => this.original!.setTexture(t));
                this.original!.setParts(parts);
                this.addToScene(ORIGINAL_ID, `${preview ? 'Preview' : 'Original'}: ${obj.name}`, info.vertices, countTriangles(parts));
                this.setStatus(missing.length
                    ? `⚠️ Loaded ${obj.name} without ${missing.join(', ')}: select the images together with the OBJ`
                    : info.vertices > BROWSER_VERTICES
                        ? `⚠️ Loaded ${obj.name}, but compressing more than about 5 million vertices needs more memory than a browser gives`
                        : `✅ Loaded ${obj.name}`);
            }
            if (compressed) await this.openCompressed(compressed.name, new Uint8Array(await compressed.arrayBuffer()));
            this.applyViewMode();
            this.frame();
        });
        if (!done) return;
        if (compressed && this.file) await this.startStream();
        else this.banner?.selectStage('preprocess');
    }

    /** Gives up the running operation, so that another model can be loaded at any time. */
    private async cancel(): Promise<void> {
        if (!this.busy) return;
        this.stopRequested = true;
        this.client!.terminate();
        this.client = new CompressionClient();
        await this.running;
    }

    /** A compressed file skips the stages that made it. */
    private async startStream(): Promise<void> {
        if (!this.source) {
            this.banner?.updateStageStatus('preprocess', 'skipped');
            this.banner?.updateStageStatus('compress', 'skipped');
        }
        this.banner?.selectStage('stream');
        await this.executeStage('stream');
    }

    private async loadExample(id: string): Promise<void> {
        const example = EXAMPLES.find((e) => e.id === id);
        if (!example) return;
        const request = ++this.request;
        this.banner?.setExample(id);
        this.setStatus(`Loading ${example.name}...`);
        try {
            if (example.url) {
                await this.openUrl(await example.url(), id);
                return;
            }
            let files = await example.files();
            if (example.packed) files = [await unpack(files[0])];
            if (request !== this.request) return;
            await this.openFiles(files, id);
            if (request === this.request && this.source) this.setStatus(`✅ Loaded ${example.name}: ${example.traits}. Press Run All to compress and stream it`);
        } catch (error) {
            this.setStatus(`❌ ${messageOf(error)}`);
        }
    }

    /** Streams a compressed file from a web address: decoding starts with its first bytes. */
    private async openUrl(url: string, example: string | null = null): Promise<void> {
        const request = ++this.request;
        await this.cancel();
        if (request !== this.request) return;
        const name = decodeURIComponent(new URL(url).pathname.split('/').pop() || 'model.plyc');
        const done = await this.exclusive('load', async () => {
            this.clearModels();
            this.banner?.setExample(example);
            this.setStatus(`🌐 Connecting to ${new URL(url).host || name}...`);
            await this.client!.openUrl(url);
            this.file = { name, bytes: null, remote: true };
            this.showDecoded(name);
            this.show(await this.client!.advance(Infinity, 0, 0));
            this.applyViewMode();
        });
        if (done) await this.startStream();
    }

    private async refreshLibrary(): Promise<void> {
        try {
            this.parameters?.setStoredFiles(await listFiles());
        } catch (error) {
            meshLogger.warn('Compressed files are not available', { error: messageOf(error) });
        }
    }

    private async openStored(name: string): Promise<void> {
        try {
            this.request++;
            await this.openFiles([await readFile(name)]);
        } catch (error) {
            this.setStatus(`❌ ${messageOf(error)}`);
        }
    }

    private async openCompressed(name: string, bytes: Uint8Array): Promise<void> {
        await this.client!.open(bytes);
        this.file = { name, bytes, remote: false };
        this.showDecoded(name);
        // The header alone gives the coarsest shape and the size of the model.
        this.show(await this.client!.seek(0));
    }

    private showDecoded(name: string): void {
        this.decoded!.clear();
        this.scenePanel?.removeMesh(DECODED_ID);
        this.addToScene(DECODED_ID, `Decoded: ${name}`, 0, 0);
        this.stream = null;
        this.receiving = null;
        this.player!.show();
    }

    private addToScene(id: string, name: string, vertices: number, triangles: number): void {
        this.scenePanel?.addMesh({ id, name, vertices, triangles, visible: true });
    }

    private clearModels(): void {
        this.original?.clear();
        this.decoded?.clear();
        this.scenePanel?.removeMesh(ORIGINAL_ID);
        this.scenePanel?.removeMesh(DECODED_ID);
        this.source = this.file = this.report = this.stream = null;
        this.receiving = null;
        this.error = [];
        this.banner?.reset();
        this.parameters?.showStage('load');
        this.player?.hide();
        this.renderStats();
    }

    // ========================
    // Pipeline
    // ========================

    /** Runs a stage unless another is running. Resolves to its success. */
    private exclusive(stageId: string, action: () => Promise<void>): Promise<boolean> {
        if (this.busy) {
            this.setStatus('⏳ Wait for the current operation to finish, or load another model');
            return Promise.resolve(false);
        }
        this.busy = true;
        const running = this.run(stageId, action);
        this.running = running;
        return running;
    }

    private async run(stageId: string, action: () => Promise<void>): Promise<boolean> {
        try {
            await this.stop();
            this.banner?.updateStageStatus(stageId, 'active');
            await action();
            this.banner?.updateStageStatus(stageId, 'completed');
            return true;
        } catch (error) {
            if (error instanceof Cancelled) {
                this.banner?.updateStageStatus(stageId, 'pending');
                return false;
            }
            if (error instanceof OutOfMemory) {
                this.clearModels();
                this.client!.terminate();
                this.client = new CompressionClient();
            }
            meshLogger.error(`Stage failed: ${stageId}`, { error: messageOf(error) });
            this.banner?.updateStageStatus(stageId, 'failed');
            this.setStatus(`❌ ${messageOf(error)}`);
            return false;
        } finally {
            this.busy = false;
            this.renderStats();
        }
    }

    private async executeStage(stageId: string): Promise<boolean> {
        const stages: Record<string, () => Promise<void>> = {
            load: async () => {
                if (!this.source && !this.file) throw new Error('Choose an example, or open a file from the toolbar, first');
            },
            preprocess: async () => {
                const { info } = this.requireSource();
                this.partsOpen = true;
                const kinds = ([['Closed', 'closed'], ['Bordered', 'with borders'], ['NonManifold', 'non-manifold'], ['Wire', 'without faces']] as const)
                    .filter(([key]) => info.kinds[key]).map(([key, label]) => `${info.kinds[key]} ${label}`);
                this.setStatus(`✅ ${info.components} part${info.components > 1 ? 's' : ''}: ${kinds.join(', ')}`);
            },
            compress: () => this.compress(),
            stream: async () => {
                if (!this.file) throw new Error('Compress a mesh or open a compressed file first');
            },
            export: () => this.export()
        };
        if (!this.source && this.file && (stageId === 'preprocess' || stageId === 'compress')) {
            this.setStatus('ℹ️ This file is already compressed: load an OBJ file or another example to run this stage');
            return false;
        }
        const done = await this.exclusive(stageId, stages[stageId]);
        if (done && stageId === 'stream') {
            if (this.stream?.level) await this.seek(0);
            void this.play();
        } else if (done) {
            if (stageId === 'compress') this.banner?.updateStageStatus('preprocess', 'completed');
            // Ready for the next one: the button names it.
            const next: Record<string, string> = { load: 'preprocess', preprocess: 'compress', compress: 'stream' };
            if (next[stageId]) this.banner?.selectStage(this.source ? next[stageId] : 'stream');
        }
        return done;
    }

    /** Up to streaming; downloading is left to an explicit export. */
    private async executeAllStages(): Promise<void> {
        for (const stageId of this.source ? ['load', 'preprocess', 'compress', 'stream'] : ['load', 'stream']) {
            this.banner?.selectStage(stageId);
            if (!(await this.executeStage(stageId))) return;
        }
    }

    private requireSource(): Source {
        if (!this.source) throw new Error('Load an OBJ file first');
        return this.source;
    }

    private async compress(): Promise<void> {
        const source = this.requireSource();
        const start = performance.now();
        const labels: Record<string, string> = {
            read: 'Reading the mesh again', analyse: 'Analysing', preprocess: 'Preparing', simplify: 'Simplifying and coding', texture: 'Coding textures', encode: 'Coding the mesh', multiplex: 'Interleaving mesh and texture'
        };
        this.setStatus('🗜️ Compressing...');
        const { bytes, ...report } = await this.client!.compress(this.parameters!.compressOptions, (stage, fraction) => {
            this.banner?.setProgress(fraction);
            this.setStatus(`🗜️ ${labels[stage] ?? stage}... ${Math.round(fraction * 100)}%`);
        });
        const ms = performance.now() - start;
        const name = source.name.replace(/\.obj$/i, '') + '.plyc';
        // A full or blocked storage must not lose the result.
        await saveFile(name, bytes).then(() => this.refreshLibrary())
            .catch((error) => meshLogger.warn('The compressed file was not stored', { error: messageOf(error) }));
        this.setStatus('📡 Decoding the result...');
        await this.openCompressed(name, bytes);
        this.report = { ...report, ms };
        this.show(await this.client!.seek(Infinity));
        this.applyViewMode();
        this.scheduleError();
        const ratio = source.bytes / report.totalBytes;
        this.setStatus(`✅ ${formatBytes(source.bytes)} → ${formatBytes(report.totalBytes)} (${ratio.toFixed(1)}× smaller) in ${formatDuration(ms)}`);
    }

    private async export(): Promise<void> {
        if (!this.file) throw new Error('Compress a mesh or open a compressed file first');
        const { name } = this.file;
        if (this.parameters!.exportFormat === 'plyc') {
            const bytes = this.file.bytes ?? await this.client!.bytes();
            await download(new Blob([bytes as BlobPart], { type: 'application/octet-stream' }), name);
            this.setStatus(`💾 ${name} (${formatBytes(bytes.length)})`);
        } else {
            const objName = name.replace(/\.plyc$/i, '') + `-level-${this.stream?.level ?? 0}.obj`;
            await download(new Blob([await this.client!.exportObj()], { type: 'text/plain' }), objName);
            this.setStatus(`💾 ${objName}`);
        }
    }

    // ========================
    // Streaming
    // ========================

    /** Streams from the current level, or from the start if the model is complete. */
    private async play(): Promise<void> {
        const file = this.file;
        if (!file || this.busy) return;
        if (this.stream?.finished) await this.seek(0);
        else await this.seeking;
        // Another operation may have started meanwhile.
        if (this.playing || this.busy || this.file !== file) return;
        if (!this.stream?.level) this.receiving = 0;
        this.stopRequested = false;
        this.player!.setPlaying(true);
        this.playing = this.playLoop().catch((error) => this.fail(error)).finally(() => {
            this.playing = null;
            this.player!.setPlaying(false);
            this.settled();
        });
    }

    private async playLoop(): Promise<void> {
        const file = this.file!;
        this.setStatus(`📡 Streaming ${file.name}`);
        let last = performance.now();
        // Decoding time between two displays: longer when displaying is slow.
        let slice = 100;
        let allowed = this.stream?.received ?? 0;
        while (!this.stopRequested) {
            const now = performance.now();
            const rate = this.player!.bytesPerSecond(this.stream?.total ?? 0, file.remote);
            // A slow network does not build up a credit for later.
            allowed = rate === Infinity ? Infinity
                : Math.min(allowed, (this.stream?.received ?? 0) + rate) + (rate * (now - last)) / 1000;
            if (this.receiving !== null) this.receiving += (now - last) / 1000;
            last = now;
            // Decodes all that has arrived, stopping regularly to show it.
            const decoded = this.stream?.decodeMs ?? 0;
            const state = await this.client!.advance(allowed, Infinity, slice);
            if (this.file !== file) return;
            if (state.finished && this.receiving !== null) this.receiving += (performance.now() - now) / 1000;
            this.show(state);
            slice = Math.max(100, Math.min(4000, 1.5 * (performance.now() - now - (state.decodeMs - decoded))));
            if (state.finished) {
                const time = this.receiving === null ? '' : ` in ${formatDuration(this.receiving * 1000)}`;
                this.setStatus(`✅ Received and displayed${time}, of which ${formatDuration(state.decodeMs)} to decode`);
                return;
            }
            this.checkArrival(state);
            await wait(Math.max(0, FRAME_MS - (performance.now() - now)));
        }
    }

    /** Fails if the next data will never come. */
    private checkArrival(state: StreamState): void {
        if (state.networkError && state.waiting) throw new Error(state.networkError);
        if (state.waiting && state.complete && state.received >= state.total) throw new Error('The compressed file is incomplete');
    }

    private fail(error: unknown): void {
        if (!(error instanceof Cancelled)) this.setStatus(`❌ ${messageOf(error)}`);
    }

    private async stop(): Promise<void> {
        this.stopRequested = true;
        await this.playing;
        await this.seeking;
    }

    /** Shows the model after a number of packets. Calls made while one is running are merged into the last one. */
    private async seek(packets: number): Promise<void> {
        if (!this.file || this.busy) return;
        const header = this.stream?.header;
        const last = header ? header.meshPackets + header.texturePackets : Infinity;
        this.seekTarget = Math.max(0, Math.min(last, packets));
        this.seeking ??= (async () => {
            this.stopRequested = true;
            await this.playing;
            while (this.seekTarget !== null) {
                const target = this.seekTarget;
                const state = await this.client!.seek(target);
                if (!this.file) break;
                this.show(state);
                if (this.seekTarget !== target) continue;
                if (state.waiting && !(state.complete && state.received >= state.total)) {
                    // The rest is still on its way.
                    this.checkArrival(state);
                    await wait(FRAME_MS);
                } else {
                    this.seekTarget = null;
                }
            }
        })().catch((error) => this.fail(error)).finally(() => {
            this.seeking = null;
            this.seekTarget = null;
            this.settled();
        });
        await this.seeking;
    }

    /** One step of the player: some edges, or a whole level. */
    private async step(direction: 1 | -1): Promise<void> {
        if (!this.stream || this.busy) return;
        const step = this.player!.step;
        this.receiving = null;
        if (step === 'level' || step === 'wave') {
            const from = this.seekTarget ?? this.stream.level;
            const partial = this.seekTarget === null && this.stream.wave !== null;
            // From the middle of a wave, going back returns to its start.
            await this.seek(step === 'level' ? this.player!.neighbour(from, partial, direction) : partial && direction < 0 ? from : from + direction);
            return;
        }
        await this.stop();
        if (this.stepping) return;
        this.stepping = true;
        try {
            this.show(await (direction > 0 ? this.client!.expand(step) : this.client!.contract(step)));
        } catch (error) {
            this.fail(error);
        } finally {
            this.stepping = false;
            this.settled();
        }
    }

    /** Next coarser level that removes at least 10% of the vertices. */
    private async simplify(): Promise<void> {
        if (!this.file) {
            if (!this.source) {
                this.setStatus('⚠️ Load a mesh first');
                return;
            }
            if (!(await this.executeStage('compress'))) return;
        }
        await this.stop();
        const before = this.stream!.vertices;
        const level = await this.client!.levelWithAtMost(Math.floor(before * 0.9));
        await this.seek(level);
        this.setStatus(`⚡ ${before.toLocaleString()} → ${this.stream!.vertices.toLocaleString()} vertices`);
    }

    /** Displays what a decoding step changed. */
    private show(state: StreamState): void {
        const previous = this.stream;
        this.stream = { ...state, parts: null, textures: [] };
        state.textures.forEach((t) => this.decoded!.setTexture(t));
        if (state.parts) this.decoded!.setParts(state.parts);
        this.player!.update(state, this.receiving);
        // A file from the network tells its size with its first bytes.
        if (this.file?.remote && state.header && !previous?.header) this.frame();
        this.statusBar?.updateStats({ vertices: state.vertices, triangles: state.faces });
        if (previous?.level !== state.level || previous.vertices !== state.vertices) this.error = [];
        if (performance.now() - this.statsTime > 250) this.renderStats();
    }

    /** Once the display stops changing. */
    private settled(): void {
        if (this.stream) this.scenePanel?.updateMeshCounts(DECODED_ID, this.stream.vertices, this.stream.faces);
        this.renderStats();
        this.scheduleError();
    }

    private scheduleError(): void {
        window.clearTimeout(this.errorTimer);
        if (!this.source || !this.stream) return;
        this.errorTimer = window.setTimeout(async () => {
            if (this.playing || this.seeking || this.busy || !this.source || !this.stream) return;
            const { level, vertices } = this.stream;
            const error = await this.client!.error().catch(() => []);
            if (this.stream?.level === level && this.stream.vertices === vertices) {
                this.error = error;
                this.renderStats();
            }
        }, 250);
    }

    // ========================
    // Display
    // ========================

    private setViewMode(mode: ViewMode): void {
        this.viewMode = mode;
        this.applyViewMode();
        this.frame();
        if (mode !== 'result' && !this.source) {
            this.setStatus('⚠️ To compare, select the original OBJ together with the PLYC file');
        }
    }

    private get showsOriginal(): boolean {
        return !!this.source && (this.viewMode !== 'result' || !this.file);
    }

    private get showsDecoded(): boolean {
        return !!this.file && (this.viewMode !== 'original' || !this.source);
    }

    private applyViewMode(): void {
        const both = this.showsOriginal && this.showsDecoded;
        const shift = both ? this.compareShift : 0;
        this.original!.setOffset(-shift);
        this.decoded!.setOffset(shift);
        this.original!.setVisible(this.showsOriginal);
        this.decoded!.setVisible(this.showsDecoded);
        this.scenePanel?.setMeshVisibility(ORIGINAL_ID, this.showsOriginal);
        this.scenePanel?.setMeshVisibility(DECODED_ID, this.showsDecoded);
    }

    private get modelSize(): [number, number, number] {
        return this.source?.size ?? this.stream?.size ?? [1, 1, 1];
    }

    /** Frames the full model, even if only its first bytes are there. */
    private frame(): void {
        const [x, y, z] = this.modelSize.map((v) => v / 2);
        const w = this.showsOriginal && this.showsDecoded ? x * 2.1 + 0.05 : x;
        if (this.source || this.file) this.viewer.center_on_box(-w, -y, -z, w, y, z);
    }

    private framePart(index: number): void {
        const part = this.source?.info.parts[index];
        if (!part) return;
        const [a, b] = [part.from, part.to];
        const shift = this.showsOriginal && this.showsDecoded ? -this.compareShift : 0;
        this.viewer.center_on_box(a[0] + shift, a[1], a[2], b[0] + shift, b[1], b[2]);
    }

    private get compareShift(): number {
        return this.modelSize[0] * 0.55 + 0.05;
    }

    private setStatus(status: string): void {
        this.statusBar?.updateStats({ status });
    }

    private renderStats(): void {
        this.statsTime = performance.now();
        const sections: string[] = [];
        const add = (title: string, rows: [string, string][]) => sections.push(`
            <div class="stats-section"><h5>${title}</h5>
                ${rows.map(([k, v]) => `<div class="stats-row"><span>${k}</span><span>${escapeHtml(v)}</span></div>`).join('')}
            </div>`);
        const n = (v: number) => v.toLocaleString();
        if (this.source) {
            const { info, bytes, missing } = this.source;
            add('Original', [
                ['Vertices', n(info.vertices)],
                ...(this.source.preview ? [['Display', 'Lighter preview'] as [string, string]] : []),
                ['Faces', n(info.faces)],
                ['Triangles / quads / other', `${n(info.triangles)} / ${n(info.quads)} / ${n(info.polygons)}`],
                ['Parts', n(info.components)],
                ['Non-manifold edges', n(info.complexEdges)],
                ['Border edges', n(info.borderEdges)],
                ['Merged vertices', n(info.mergedVertices)],
                ...(missing.length ? [['Missing textures', missing.join(', ')] as [string, string]] : []),
                ['Size with textures', formatBytes(bytes)]
            ]);
        }
        if (this.file) {
            const rows: [string, string][] = [['Size', formatBytes(this.stream?.total ?? 0)]];
            if (this.report) {
                rows.push(['Mesh', formatBytes(this.report.meshBytes + this.report.headerBytes)]);
                rows.push(['Textures', formatBytes(this.report.textureBytes)]);
                rows.push(['Mesh bits per vertex', ((8 * (this.report.meshBytes + this.report.headerBytes)) / Math.max(1, this.report.vertices)).toFixed(1)]);
                const names = ['– vertices to split', '– positions', '– edges and faces', '– texture coordinates'];
                this.report.parts.forEach((bits, i) => { if (bits > 0) rows.push([names[i], (bits / Math.max(1, this.report!.vertices)).toFixed(1)]); });
            }
            if (this.source) rows.push(['Ratio', `${(this.source.bytes / Math.max(1, this.stream?.total ?? 0)).toFixed(1)}×`]);
            add('Compressed', rows);
        }
        const timing: [string, string][] = [];
        if (this.source) timing.push(['Loading and analysis', formatDuration(this.source.loadMs)]);
        if (this.report) {
            const { ms, phases, vertices } = this.report;
            const names: Record<string, string> = { preprocess: '– preparation', simplify: '– simplification', encode: '– coding the mesh', texture: '– coding textures', multiplex: '– interleaving' };
            timing.push(['Compression', formatDuration(ms)]);
            Object.entries(names).forEach(([key, name]) => { if (phases[key] >= 1) timing.push([name, formatDuration(phases[key])]); });
            timing.push(['Compression speed', `${n(Math.round(vertices / (ms / 1000)))} vertices/s`]);
        }
        if (this.stream?.finished) timing.push(['Decompression', formatDuration(this.stream.decodeMs)]);
        if (timing.length) add('Time', timing);
        if (this.stream?.header) {
            const s = this.stream;
            add('Displayed level', [
                ['Vertices', n(s.vertices)],
                ['Faces', n(s.faces)],
                ['Data used', `${formatBytes(s.consumed)} (${((100 * s.consumed) / s.total).toFixed(1)}%)`],
                ...(this.error.length ? [
                    ['Mean error', `${(100 * this.error[0]).toFixed(3)}% of diagonal`],
                    ['Largest error', `${(100 * this.error[1]).toFixed(3)}% of diagonal`]
                ] as [string, string][] : [])
            ]);
        }
        if (this.source && this.source.info.parts.length > 0) sections.push(this.partsSection());
        this.statsElement.innerHTML = sections.length ? `<div class="compression-stats">${sections.join('')}</div>` : '';
    }

    /** Connected components, as sub-meshes. A click frames one of them. */
    private partsSection(): string {
        const { parts, components } = this.source!.info;
        const labels = { closed: 'Closed', bordered: 'With borders', nonManifold: 'Non-manifold', wire: 'No faces' };
        const rows = parts.map((p, i) => {
            const details = [
                `${p.vertices.toLocaleString()} vertices`,
                ...(p.holes ? [`${p.holes} hole${p.holes > 1 ? 's' : ''}`] : []),
                ...(p.genus ? [`genus ${p.genus}`] : []),
                ...(p.complexEdges ? [`${p.complexEdges} complex edges`] : []),
                ...(p.complexVertices ? [`${p.complexVertices} complex vertices`] : []),
                ...(p.flippedEdges ? ['mixed orientation'] : [])
            ];
            return `<li><button data-part="${i}" title="Look at this part">
                <span>#${i + 1} ${labels[p.kind]}</span><span>${details.join(' · ')}</span></button></li>`;
        }).join('');
        const more = components > parts.length ? `<p>${(components - parts.length).toLocaleString()} smaller parts not listed</p>` : '';
        return `<details class="stats-section stats-parts" ${this.partsOpen ? 'open' : ''}>
            <summary>Sub-meshes (${components.toLocaleString()})</summary><ul>${rows}</ul>${more}</details>`;
    }

    // ========================
    // Batch test
    // ========================

    /** Compresses and decodes every test mesh in a separate worker, and checks the result. */
    private async runBatchTest(): Promise<void> {
        const client = new CompressionClient();
        const results: BatchTestResult[] = [];
        try {
            for (const [path, read] of Object.entries(TEST_ASSETS)) {
                const meshName = path.split('/').slice(-2).join('/');
                this.setStatus(`🧪 ${meshName}`);
                let failedStage = 'load';
                try {
                    const { info } = await client.load({ obj: new Blob([await read()]), mtls: [], images: [] });
                    failedStage = 'compress';
                    const report = await client.compress(this.parameters!.compressOptions);
                    failedStage = 'stream';
                    await client.open(report.bytes);
                    const state = await client.seek(Infinity);
                    const [, max = 0] = await client.error();
                    if (!state.finished || state.vertices !== report.vertices || state.faces !== report.faces) {
                        throw new Error('The decoded mesh differs from the coded one');
                    }
                    if (max > 0.01) throw new Error(`Geometric error too large: ${(max * 100).toFixed(2)}%`);
                    results.push({
                        meshName, success: true,
                        summary: `${info.vertices} vertices, ${info.faces} faces → ${report.totalBytes} bytes, ${report.waves} waves`
                    });
                } catch (error) {
                    results.push({ meshName, success: false, failedStage, error: messageOf(error) });
                }
                this.banner?.displayBatchResults(results);
            }
        } finally {
            client.terminate();
        }
        this.setStatus(`🧪 Batch test: ${results.filter((r) => r.success).length}/${results.length} passed`);
    }
}

function countTriangles(parts: { indices: Uint32Array }[]): number {
    return parts.reduce((n, p) => n + p.indices.length / 3, 0);
}

/** Decodes a compressed example into the OBJ file that it stands for. */
async function unpack(file: File): Promise<File> {
    const client = new CompressionClient();
    try {
        await client.open(new Uint8Array(await file.arrayBuffer()));
        await client.seek(Infinity);
        return new File([await client.exportObj()], file.name.replace(/\.plyc$/i, '.obj'));
    } finally {
        client.terminate();
    }
}

async function download(blob: Blob, name: string): Promise<void> {
    // Inside a Claude artifact, plain downloads are blocked and go through the host.
    const host = (window as any).claude;
    if (host?.use) {
        const downloads = await host.use('downloads');
        if (!downloads) throw new Error('Downloads are not available here');
        await downloads.save({ filename: name, data: blob });
        return;
    }
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
