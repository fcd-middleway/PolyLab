import type { UIComponent } from '../types/ui.types';
import type { CompressOptions } from '../utils/compressionTypes';
import type { StoredFile } from '../utils/compressedLibrary';
import { EXAMPLES } from '../utils/exampleMeshes';
import { escapeHtml, formatBytes } from '../utils/format';

export type ExportFormat = 'plyc' | 'obj';

/**
 * CompressionStageParameters - Shows parameters for each pipeline stage
 */
export class CompressionStageParameters implements UIComponent {
    element: HTMLElement;
    private values = {
        positionBits: 12, uvBits: 12, metric: 'Combined', textureFloor: 4,
        multiplex: 'Gain' as CompressOptions['multiplex'], lossless: false, mergeVertices: true, linkComponents: false, exportFormat: 'plyc' as ExportFormat,
    };

    private stage = 'load';
    private url = '';
    private files: StoredFile[] = [];

    constructor(private callbacks: { onExample: (id: string) => void; onOpenStored: (name: string) => void; onOpenUrl: (url: string) => void; onDeleteStored: (name: string) => void }) {
        this.element = document.createElement('div');
        this.element.className = 'compression-stage-parameters';
        // Values outlive the form, which is rebuilt each time a stage is shown.
        this.element.addEventListener('input', (e) => {
            const field = e.target as HTMLInputElement | HTMLSelectElement;
            const key = field.dataset.param as keyof typeof this.values | undefined;
            if (!key) return;
            const value = field instanceof HTMLInputElement && field.type === 'checkbox' ? field.checked
                : typeof this.values[key] === 'number' ? Number(field.value) : field.value;
            Object.assign(this.values, { [key]: value });
            const output = this.element.querySelector(`[data-output="${key}"]`);
            if (output) output.textContent = `${value} bits`;
            // Lossless restores the exact coordinates and pixels: other settings follow.
            if (key === 'lossless') this.showStage(this.stage);
        });
        this.element.addEventListener('submit', (e) => {
            e.preventDefault();
            this.url = this.element.querySelector<HTMLInputElement>('#stream-url')!.value.trim();
            if (this.url) this.callbacks.onOpenUrl(this.url);
        });
        this.element.addEventListener('click', (e) => {
            const button = (e.target as HTMLElement).closest<HTMLElement>('[data-open], [data-delete], [data-example]');
            if (button?.dataset.open !== undefined) this.callbacks.onOpenStored(button.dataset.open);
            else if (button?.dataset.example !== undefined) this.callbacks.onExample(button.dataset.example);
            else if (button?.dataset.delete !== undefined) this.callbacks.onDeleteStored(button.dataset.delete);
        });
    }

    get compressOptions(): CompressOptions {
        const { exportFormat: _, ...options } = this.values;
        return options.lossless ? { ...options, textureFloor: 0 } : options;
    }

    /** Files listed in the load stage. */
    setStoredFiles(files: StoredFile[]): void {
        this.files = files;
        if (this.stage === 'load') this.showStage('load');
    }

    get exportFormat(): ExportFormat {
        return this.values.exportFormat;
    }

    /**
     * Show parameters for a specific stage
     */
    showStage(stageId: string): void {
        this.stage = stageId;
        const content: Record<string, () => string> = {
            load: () => this.section('📂 Load Mesh',
                'Load a mesh to compress, or a compressed file to stream.', `
                <div class="param-item"><label>Mesh:</label><span>OBJ, with its MTL and images</span></div>
                <div class="param-item"><label>Compressed:</label><span>PLYC</span></div>`,
                'Select or drop the OBJ, MTL and image files together to get the textures. Any surface works: polygons, holes, several parts, non-manifold edges.') + this.examples() + this.address() + this.storedFiles(),
            preprocess: () => this.section('🔍 Pre-process',
                'Merges duplicated vertices, cleans degenerate faces and reports on the topology.', '',
                'Non-manifold edges and isolated elements are kept: the codec handles them.'),
            compress: () => this.section('🗜️ Compress',
                'Simplifies the mesh by waves of edge contractions and codes how to undo each of them.', `
                ${this.toggle('lossless', 'Lossless: exact coordinates and pixels')}
                ${this.toggle('mergeVertices', 'Merge vertices at the same position')}
                ${this.bits('positionBits', 'Position precision')}
                ${this.bits('uvBits', 'Texture coordinate precision')}
                ${this.select('metric', 'Metric', [
                    ['Combined', 'Geometry + texture'], ['Geometry', 'Geometry'],
                    ['Texture', 'Texture'], ['EdgeLength', 'Edge length']])}
                ${this.select('textureFloor', 'Texture quality', [
                    ['0', 'Lossless'], ['3', 'Very high'], ['4', 'High'], ['5', 'Medium'], ['6', 'Low']])}
                ${this.select('multiplex', 'Order of mesh and texture', [
                    ['Gain', 'Visual gain per byte (best at low rates)'], ['Thesis', 'Visual quality per byte (thesis)'],
                    ['Proportional', 'Even split (fastest)']])}
                ${this.toggle('linkComponents', 'Link separate parts')}`,
                this.values.lossless
                    ? 'The last packet restores the original coordinates bit for bit. Levels before it use the precision above. Untick the merge to get back exactly the same vertices and faces, in another order.'
                    : 'Positions and texture coordinates are rounded to this precision. After that, the mesh is coded without loss.'),
            stream: () => this.section('📡 Stream',
                'Decodes the compressed file as its bytes arrive, at the bandwidth chosen in the player.', '',
                'Pause at any time, then step edge by edge, by 10, 100 or 1,000 edges, wave by wave, or level by level. A level groups waves so that each grows the data read by half. Use Compare in the toolbar to see the original next to it.'),
            export: () => this.section('💾 Export', 'Downloads the result.', `
                ${this.select('exportFormat', 'Format', [
                    ['plyc', 'Compressed file (.plyc)'], ['obj', 'Displayed level (.obj)']])}`,
                'The OBJ holds the level of detail shown at that moment, without its texture image.'),
        };
        this.element.innerHTML = content[stageId]?.() ?? '';
    }

    private section(title: string, description: string, body: string, hint: string): string {
        return `
            <div class="stage-params-section">
                <h4>${title}</h4>
                <p class="param-description">${description}</p>
                <div class="param-group">${body}</div>
                <div class="param-hint">💡 ${hint}</div>
            </div>`;
    }

    private examples(): string {
        return `
            <div class="stage-params-section">
                <h4>🧪 Examples</h4>
                <ul class="stored-files">${EXAMPLES.map((e) => `
                    <li><button class="example-open" data-example="${e.id}"><span>${e.icon} ${e.name}</span><span>${e.traits}</span></button></li>`).join('')}
                </ul>
            </div>`;
    }

    private address(): string {
        return `
            <div class="stage-params-section">
                <h4>🌐 Stream from a web address</h4>
                <form class="stream-url">
                    <input type="url" id="stream-url" placeholder="https://…/model.plyc" aria-label="Address of a PLYC file" value="${escapeHtml(this.url)}" required />
                    <button type="submit">Stream</button>
                </form>
                <p class="param-description">The model shows up while the file is still arriving. The server must allow this site (CORS).</p>
            </div>`;
    }

    private storedFiles(): string {
        const rows = this.files.map((f) => `
            <li>
                <button class="stored-open" data-open="${escapeHtml(f.name)}" title="Stream this file">
                    <span>📦 ${escapeHtml(f.name)}</span><span>${formatBytes(f.size)}</span>
                </button>
                <button class="stored-delete" data-delete="${escapeHtml(f.name)}" title="Delete ${escapeHtml(f.name)}">✕</button>
            </li>`).join('');
        return `
            <div class="stage-params-section">
                <h4>🗄️ Compressed files</h4>
                ${rows ? `<ul class="stored-files">${rows}</ul>` : '<p class="param-description">The meshes you compress are kept here, in this browser.</p>'}
            </div>`;
    }

    private bits(key: 'positionBits' | 'uvBits', label: string): string {
        const value = this.values[key];
        return `
            <div class="param-item">
                <label for="param-${key}">${label}: <span data-output="${key}">${value} bits</span></label>
                <input type="range" class="param-slider" id="param-${key}" data-param="${key}" min="8" max="16" step="1" value="${value}" />
            </div>`;
    }

    private select(key: 'metric' | 'textureFloor' | 'exportFormat' | 'multiplex', label: string, options: [string, string][]): string {
        const locked = key === 'textureFloor' && this.values.lossless;
        const value = locked ? '0' : String(this.values[key]);
        return `
            <div class="param-item">
                <label for="param-${key}">${label}:</label>
                <select id="param-${key}" class="param-select" data-param="${key}" ${locked ? 'disabled' : ''}>
                    ${options.map(([v, text]) => `<option value="${v}" ${v === value ? 'selected' : ''}>${text}</option>`).join('')}
                </select>
            </div>`;
    }

    private toggle(key: 'lossless' | 'mergeVertices' | 'linkComponents', label: string): string {
        return `
            <label class="param-item param-check">
                <input type="checkbox" data-param="${key}" ${this.values[key] ? 'checked' : ''} /> ${label}
            </label>`;
    }

    render(): void { /* See showStage. */ }

    destroy(): void {
        this.element.remove();
    }
}
