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
import { CompressionClient } from '../utils/compressionClient';
import type { CompressionReport, LoadedSource, StreamState } from '../utils/compressionTypes';
import { deleteFile, listFiles, readFile, saveFile } from '../utils/compressedLibrary';
import { EXAMPLES } from '../utils/exampleMeshes';
import { ViewerModel } from '../utils/viewerModel';
import { escapeHtml, formatBytes } from '../utils/format';
import { meshLogger } from '../utils/logger';

/** Repository meshes used by the batch test, loaded on demand. */
const TEST_ASSETS = import.meta.glob('../../../../../test-assets/compression/**/*.obj', { query: '?raw', import: 'default' }) as Record<string, () => Promise<string>>;

const ORIGINAL_ID = 'compression-original';
const DECODED_ID = 'compression-decoded';
const FRAME_MS = 40;

type Source = { name: string; bytes: number } & Pick<LoadedSource, 'info' | 'missing' | 'size'>;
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
    private file: { name: string; bytes: Uint8Array } | null = null;
    private report: CompressionReport | null = null;
    private stream: StreamState | null = null;
    /** `[rms, max]` of the displayed level. */
    private error: number[] = [];
    private viewMode: ViewMode = 'result';

    private busy = false;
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
                onLoad: async (content, filename) => this.openFiles([new File([content], filename)]),
                onError: (error) => this.setStatus(`❌ ${messageOf(error)}`),
                onFiles: (files) => this.openFiles(files),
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
            onSeek: (level) => { void this.seek(level); }
        });

        this.banner = new CompressionPipelineBanner();
        this.banner.element.appendChild(this.player.element);
        this.banner.onStageSelect((stageId) => this.parameters?.showStage(stageId));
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

        const panel = this.detailsPanel?.element.querySelector('.panel-content');
        if (panel && this.parameters) panel.replaceChildren(this.parameters.element, this.statsElement);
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
    private async openFiles(files: File[]): Promise<void> {
        const ending = (...extensions: string[]) => files.filter((f) => extensions.some((e) => f.name.toLowerCase().endsWith(e)));
        const obj = ending('.obj')[0];
        const compressed = ending('.plyc')[0];
        if (!obj && !compressed) {
            this.setStatus('❌ Select an OBJ file (with its MTL and images) or a PLYC file');
            return;
        }
        await this.exclusive('load', async () => {
            this.clearModels();
            if (obj) {
                this.setStatus(`Loading ${obj.name}...`);
                const images = ending('.png', '.jpg', '.jpeg', '.webp', '.bmp');
                const loaded = await this.client!.load({
                    obj: await obj.text(),
                    mtls: await Promise.all(ending('.mtl').map((f) => f.text())),
                    images: images.map((f) => ({ name: f.name, blob: f }))
                });
                const { parts, textures, textureBytes, info, missing, size } = loaded;
                this.source = { name: obj.name, bytes: obj.size + textureBytes, info, missing, size };
                textures.forEach((t) => this.original!.setTexture(t));
                this.original!.setParts(parts);
                this.addToScene(ORIGINAL_ID, `Original: ${obj.name}`, info.vertices, countTriangles(parts));
                this.setStatus(missing.length
                    ? `⚠️ Loaded ${obj.name} without ${missing.join(', ')}: select the images together with the OBJ`
                    : `✅ Loaded ${obj.name}`);
            }
            if (compressed) await this.openCompressed(compressed.name, new Uint8Array(await compressed.arrayBuffer()));
            this.applyViewMode();
            this.frame();
        });
        if (compressed && this.file) await this.executeStage('stream');
    }

    private async loadExample(id: string): Promise<void> {
        const example = EXAMPLES.find((e) => e.id === id);
        if (!example) return;
        this.setStatus(`Loading ${example.name}...`);
        try {
            await this.openFiles(await example.files());
            if (this.source) this.setStatus(`✅ Loaded ${example.name}: ${example.traits}. Press Run All to compress and stream it`);
            else if (this.file) this.setStatus(`📡 Streaming ${example.name}`);
        } catch (error) {
            this.setStatus(`❌ ${messageOf(error)}`);
        }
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
            await this.openFiles([await readFile(name)]);
            if (this.file) this.setStatus(`📡 Streaming ${name}`);
        } catch (error) {
            this.setStatus(`❌ ${messageOf(error)}`);
        }
    }

    private async openCompressed(name: string, bytes: Uint8Array): Promise<void> {
        await this.client!.open(bytes);
        this.file = { name, bytes };
        this.decoded!.clear();
        this.scenePanel?.removeMesh(DECODED_ID);
        this.addToScene(DECODED_ID, `Decoded: ${name}`, 0, 0);
        this.stream = null;
        // The header alone gives the coarsest shape and the size of the model.
        this.show(await this.client!.seek(0));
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
    private async exclusive(stageId: string, action: () => Promise<void>): Promise<boolean> {
        if (this.busy) {
            this.setStatus('⏳ Wait for the current operation to finish');
            return false;
        }
        this.busy = true;
        try {
            await this.stop();
            this.banner?.updateStageStatus(stageId, 'active');
            await action();
            this.banner?.updateStageStatus(stageId, 'completed');
            return true;
        } catch (error) {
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
                if (!this.source && !this.file) throw new Error('Choose a file in the toolbar first');
            },
            preprocess: async () => {
                const { info } = this.requireSource();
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
        const done = await this.exclusive(stageId, stages[stageId]);
        if (done && stageId === 'stream') {
            if (this.stream?.level) await this.seek(0);
            void this.play();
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
            preprocess: 'Preparing', simplify: 'Simplifying and coding', texture: 'Coding textures', encode: 'Coding the mesh', multiplex: 'Interleaving mesh and texture'
        };
        this.setStatus('🗜️ Compressing...');
        const { bytes, ...report } = await this.client!.compress(this.parameters!.compressOptions, (stage, fraction) => {
            this.banner?.setProgress(fraction);
            this.setStatus(`🗜️ ${labels[stage] ?? stage}... ${Math.round(fraction * 100)}%`);
        });
        const seconds = ((performance.now() - start) / 1000).toFixed(1);
        const name = source.name.replace(/\.obj$/i, '') + '.plyc';
        // A full or blocked storage must not lose the result.
        await saveFile(name, bytes).then(() => this.refreshLibrary())
            .catch((error) => meshLogger.warn('The compressed file was not stored', { error: messageOf(error) }));
        await this.openCompressed(name, bytes);
        this.report = report;
        this.show(await this.client!.seek(Infinity));
        this.applyViewMode();
        this.scheduleError();
        const ratio = source.bytes / report.totalBytes;
        this.setStatus(`✅ ${formatBytes(source.bytes)} → ${formatBytes(report.totalBytes)} (${ratio.toFixed(1)}× smaller) in ${seconds} s`);
    }

    private async export(): Promise<void> {
        if (!this.file) throw new Error('Compress a mesh or open a compressed file first');
        const { name, bytes } = this.file;
        if (this.parameters!.exportFormat === 'plyc') {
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
        if (!this.file || this.busy) return;
        if (this.stream?.finished) await this.seek(0);
        else await this.seeking;
        if (this.playing) return;
        this.stopRequested = false;
        this.player!.setPlaying(true);
        this.playing = this.playLoop().catch((error) => this.setStatus(`❌ ${messageOf(error)}`)).finally(() => {
            this.playing = null;
            this.player!.setPlaying(false);
            this.settled();
        });
    }

    private async playLoop(): Promise<void> {
        const start = performance.now();
        let last = start;
        let arrived = this.stream?.received ?? 0;
        while (!this.stopRequested) {
            const now = performance.now();
            const rate = this.player!.bytesPerSecond(this.stream?.total ?? 0);
            arrived += (rate * (now - last)) / 1000;
            last = now;
            // Without a bandwidth limit, one level per frame keeps the refinement visible.
            const unlimited = rate === Infinity;
            if (unlimited) arrived = Infinity;
            const state = await this.client!.advance(arrived, unlimited ? 1 : Infinity, 100);
            if (this.stopRequested && !this.file) return;
            this.show(state);
            arrived = Math.min(arrived, state.total);
            if (state.finished) {
                this.setStatus(`✅ Received in ${((performance.now() - start) / 1000).toFixed(1)} s`);
                return;
            }
            if (state.received >= state.total && !unlimited && state.consumed >= state.total) return;
            await wait(Math.max(0, FRAME_MS - (performance.now() - now)));
        }
    }

    private async stop(): Promise<void> {
        this.stopRequested = true;
        await this.playing;
        await this.seeking;
    }

    /** Shows a given level. Calls made while one is running are merged into the last one. */
    private async seek(level: number): Promise<void> {
        if (!this.file || this.busy) return;
        const header = this.stream?.header;
        const levels = header ? header.meshPackets + header.texturePackets : Infinity;
        this.seekTarget = Math.max(0, Math.min(levels, level));
        this.seeking ??= (async () => {
            this.stopRequested = true;
            await this.playing;
            while (this.seekTarget !== null) {
                const target = this.seekTarget;
                const state = await this.client!.seek(target);
                if (!this.file) break;
                this.show(state);
                if (this.seekTarget === target) this.seekTarget = null;
            }
        })().catch((error) => {
            this.setStatus(`❌ ${messageOf(error)}`);
        }).finally(() => {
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
        if (step === 'level') {
            // From the middle of a level, going back returns to its start.
            const from = this.seekTarget ?? this.stream.level;
            await this.seek(this.stream.wave && direction < 0 ? from : from + direction);
            return;
        }
        await this.stop();
        if (this.stepping) return;
        this.stepping = true;
        try {
            this.show(await (direction > 0 ? this.client!.expand(step) : this.client!.contract(step)));
        } catch (error) {
            this.setStatus(`❌ ${messageOf(error)}`);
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
        this.player!.update(state);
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
            const rows: [string, string][] = [['Size', formatBytes(this.file.bytes.length)]];
            if (this.report) {
                rows.push(['Mesh', formatBytes(this.report.meshBytes + this.report.headerBytes)]);
                rows.push(['Textures', formatBytes(this.report.textureBytes)]);
                rows.push(['Mesh bits per vertex', ((8 * (this.report.meshBytes + this.report.headerBytes)) / Math.max(1, this.report.vertices)).toFixed(1)]);
            }
            if (this.source) rows.push(['Ratio', `${(this.source.bytes / this.file.bytes.length).toFixed(1)}×`]);
            add('Compressed', rows);
        }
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
                    const { info } = await client.load({ obj: await read(), mtls: [], images: [] });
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
