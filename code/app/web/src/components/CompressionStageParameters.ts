import type { UIComponent } from '../types/ui.types';
import type { CompressOptions } from '../utils/compressionTypes';

export type ExportFormat = 'plyc' | 'obj';

/**
 * CompressionStageParameters - Shows parameters for each pipeline stage
 */
export class CompressionStageParameters implements UIComponent {
    element: HTMLElement;
    private values = {
        positionBits: 12, uvBits: 12, metric: 'Combined', textureFloor: 4,
        perceptual: true, linkComponents: false, exportFormat: 'plyc' as ExportFormat,
    };

    constructor() {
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
        });
    }

    get compressOptions(): CompressOptions {
        const { exportFormat: _, ...options } = this.values;
        return options;
    }

    get exportFormat(): ExportFormat {
        return this.values.exportFormat;
    }

    /**
     * Show parameters for a specific stage
     */
    showStage(stageId: string): void {
        const content: Record<string, () => string> = {
            load: () => this.section('📂 Load Mesh',
                'Load a mesh to compress, or a compressed file to stream.', `
                <div class="param-item"><label>Mesh:</label><span>OBJ, with its MTL and images</span></div>
                <div class="param-item"><label>Compressed:</label><span>PLYC</span></div>`,
                'Select or drop the OBJ, MTL and image files together to get the textures. Any surface works: polygons, holes, several parts, non-manifold edges.'),
            preprocess: () => this.section('🔍 Pre-process',
                'Merges duplicated vertices, cleans degenerate faces and reports on the topology.', '',
                'Non-manifold edges and isolated elements are kept: the codec handles them.'),
            compress: () => this.section('🗜️ Compress',
                'Simplifies the mesh by waves of edge contractions and codes how to undo each of them.', `
                ${this.bits('positionBits', 'Position precision')}
                ${this.bits('uvBits', 'Texture coordinate precision')}
                ${this.select('metric', 'Metric', [
                    ['Combined', 'Geometry + texture'], ['Geometry', 'Geometry'],
                    ['Texture', 'Texture'], ['EdgeLength', 'Edge length']])}
                ${this.select('textureFloor', 'Texture quality', [
                    ['0', 'Lossless'], ['3', 'Very high'], ['4', 'High'], ['5', 'Medium'], ['6', 'Low']])}
                ${this.toggle('perceptual', 'Order data by visual gain')}
                ${this.toggle('linkComponents', 'Link separate parts')}`,
                'Positions and texture coordinates are rounded once to this precision. After that, the mesh is coded without loss.'),
            stream: () => this.section('📡 Stream',
                'Decodes the compressed file as its bytes arrive, at the bandwidth chosen in the player.', '',
                'Pause at any time, then move level by level. Use Compare in the toolbar to see the original next to it.'),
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

    private bits(key: 'positionBits' | 'uvBits', label: string): string {
        const value = this.values[key];
        return `
            <div class="param-item">
                <label for="param-${key}">${label}: <span data-output="${key}">${value} bits</span></label>
                <input type="range" class="param-slider" id="param-${key}" data-param="${key}" min="8" max="16" step="1" value="${value}" />
            </div>`;
    }

    private select(key: 'metric' | 'textureFloor' | 'exportFormat', label: string, options: [string, string][]): string {
        const value = String(this.values[key]);
        return `
            <div class="param-item">
                <label for="param-${key}">${label}:</label>
                <select id="param-${key}" class="param-select" data-param="${key}">
                    ${options.map(([v, text]) => `<option value="${v}" ${v === value ? 'selected' : ''}>${text}</option>`).join('')}
                </select>
            </div>`;
    }

    private toggle(key: 'perceptual' | 'linkComponents', label: string): string {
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
