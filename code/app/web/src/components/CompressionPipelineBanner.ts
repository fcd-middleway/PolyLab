import { EXAMPLES } from '../utils/exampleMeshes';
import type { UIComponent } from '../types/ui.types';
import { appLogger } from '../utils/logger';
import { escapeHtml } from '../utils/format';

/**
 * Stage status indicator
 */
export type StageStatus = 'pending' | 'active' | 'completed' | 'failed' | 'skipped';

/**
 * Pipeline stage definition for compression
 */
export interface CompressionStage {
    id: string;
    name: string;
    icon: string;
    status: StageStatus;
    description: string;
}

/**
 * Batch test result for a single mesh
 */
export interface BatchTestResult {
    meshName: string;
    success: boolean;
    failedStage?: string;
    error?: string;
    /** One line on what was measured */
    summary?: string;
}

/**
 * CompressionPipelineBanner - Pipeline for mesh compression workflow
 * Displays stages: Load → Pre-process → Compress → Stream → Export
 */
export class CompressionPipelineBanner implements UIComponent {
    element: HTMLElement;
    private stages: CompressionStage[] = [];
    private selectedStageId: string | null = null;
    private batchMode: boolean = false;
    private batchResults: BatchTestResult[] = [];
    
    // Callbacks
    private onStageSelectCallback: ((stageId: string) => void) | null = null;
    private onExecuteCallback: (() => void) | null = null;
    private onExecuteAllCallback: (() => void) | null = null;
    private onBatchTestCallback: (() => void) | null = null;
    private onExampleCallback: ((id: string) => void) | null = null;

    constructor() {
        this.initializeStages();
        this.element = this.createElement();
        this.attachEventListeners();
        this.render();
    }

    /**
     * Initialize compression pipeline stages
     */
    private initializeStages(): void {
        this.stages = [
            { id: 'load', name: 'Load', icon: '📂', status: 'pending', description: 'Load a mesh, or a compressed file' },
            { id: 'preprocess', name: 'Pre-process', icon: '🔍', status: 'pending', description: 'Clean the mesh and analyse its topology' },
            { id: 'compress', name: 'Compress', icon: '🗜️', status: 'pending', description: 'Code the mesh and its textures progressively' },
            { id: 'stream', name: 'Stream', icon: '📡', status: 'pending', description: 'Decode the compressed file progressively' },
            { id: 'export', name: 'Export', icon: '💾', status: 'pending', description: 'Download the compressed file or the displayed level' },
        ];
        // Select first stage by default
        this.selectedStageId = 'load';
    }

    private createElement(): HTMLElement {
        const banner = document.createElement('div');
        banner.className = 'compression-pipeline-banner';
        banner.innerHTML = `
            <div class="pipeline-header">
                <h3>🔧 Mesh Compression Pipeline</h3>
                <div class="pipeline-mode-selector">
                    <button class="mode-btn active" id="mode-manual">
                        <span class="btn-icon">👤</span>
                        <span class="btn-text">Manual</span>
                    </button>
                    <button class="mode-btn" id="mode-batch">
                        <span class="btn-icon">📦</span>
                        <span class="btn-text">Batch Test</span>
                    </button>
                </div>
                <div class="pipeline-actions">
                    <select class="batch-select" id="example-select" aria-label="Example models">
                        <option value="">Choose an example…</option>
                        ${EXAMPLES.map((e) => `<option value="${e.id}" title="${e.traits}">${e.icon} ${e.name}</option>`).join('')}
                    </select>
                    <button class="pipeline-btn pipeline-btn-primary" id="execute-stage-btn">
                        <span class="btn-icon">▶️</span>
                        <span class="btn-text" id="execute-stage-label">Run stage</span>
                    </button>
                    <button class="pipeline-btn pipeline-btn-accent" id="execute-all-btn">
                        <span class="btn-icon">⏭️</span>
                        <span class="btn-text">Run All</span>
                    </button>
                </div>
            </div>
            <div class="pipeline-stages-container" id="stages-container">
                <!-- Stages will be rendered here -->
            </div>
            <div class="pipeline-batch-section" id="batch-section" style="display: none;">
                <div class="batch-controls">
                    <label>Compress, stream and compare every test mesh of the repository</label>
                    <button class="batch-btn" id="batch-test-btn">
                        <span class="btn-icon">🧪</span>
                        <span class="btn-text">Run Batch Test</span>
                    </button>
                </div>
                <div class="batch-results" id="batch-results">
                    <!-- Results will appear here -->
                </div>
            </div>
        `;
        return banner;
    }

    private attachEventListeners(): void {
        // Mode selector
        const manualBtn = this.element.querySelector('#mode-manual');
        const batchBtn = this.element.querySelector('#mode-batch');
        const batchSection = this.element.querySelector('#batch-section');
        
        manualBtn?.addEventListener('click', () => {
            this.batchMode = false;
            manualBtn.classList.add('active');
            batchBtn?.classList.remove('active');
            if (batchSection) batchSection.setAttribute('style', 'display: none;');
        });
        
        batchBtn?.addEventListener('click', () => {
            this.batchMode = true;
            batchBtn.classList.add('active');
            manualBtn?.classList.remove('active');
            if (batchSection) batchSection.setAttribute('style', 'display: block;');
        });
        
        // Execute stage button
        const executeBtn = this.element.querySelector('#execute-stage-btn');
        executeBtn?.addEventListener('click', () => {
            if (this.onExecuteCallback) {
                this.onExecuteCallback();
            }
        });

        // Execute all button
        const executeAllBtn = this.element.querySelector('#execute-all-btn');
        executeAllBtn?.addEventListener('click', () => {
            if (this.onExecuteAllCallback) {
                this.onExecuteAllCallback();
            }
        });
        
        // Batch test button
        const batchTestBtn = this.element.querySelector('#batch-test-btn');
        batchTestBtn?.addEventListener('click', () => {
            this.onBatchTestCallback?.();
        });
        this.element.querySelector<HTMLSelectElement>('#example-select')?.addEventListener('change', (e) => {
            const select = e.target as HTMLSelectElement;
            if (select.value) this.onExampleCallback?.(select.value);
        });
    }

    /**
     * Render pipeline stages
     */
    render(): void {
        const container = this.element.querySelector('#stages-container');
        if (!container) return;

        const stagesHTML = this.stages.map((stage, index) => {
            const isSelected = stage.id === this.selectedStageId;
            const statusIcon = this.getStatusIcon(stage.status);
            const isLast = index === this.stages.length - 1;

            return `
                <div class="pipeline-stage-wrapper">
                    <button 
                        class="pipeline-stage ${isSelected ? 'selected' : ''} ${stage.status}"
                        data-stage-id="${stage.id}"
                        title="${stage.description}${stage.status === 'skipped' ? ' (already done in this file)' : ''}"
                    >
                        <div class="stage-icon">${stage.icon}</div>
                        <div class="stage-name">${stage.name}</div>
                        <div class="stage-status">${statusIcon}</div>
                    </button>
                    ${!isLast ? '<div class="stage-arrow">→</div>' : ''}
                </div>
            `;
        }).join('');

        container.innerHTML = stagesHTML;
        const selected = this.stages.find((s) => s.id === this.selectedStageId);
        const label = this.element.querySelector('#execute-stage-label');
        if (label && selected) label.textContent = `Run: ${selected.name}`;

        // Attach click handlers to stages
        container.querySelectorAll('.pipeline-stage').forEach(stageEl => {
            stageEl.addEventListener('click', (e) => {
                const target = e.currentTarget as HTMLElement;
                const stageId = target.dataset.stageId;
                if (stageId) {
                    this.selectStage(stageId);
                }
            });
        });

        appLogger.debug('Compression pipeline rendered', { stagesCount: this.stages.length });
    }

    /**
     * Get status icon for a stage
     */
    private getStatusIcon(status: StageStatus): string {
        switch (status) {
            case 'completed': return '✓';
            case 'active': return '…';
            case 'failed': return '✗';
            case 'skipped': return '–';
            case 'pending': return '○';
            default: return '○';
        }
    }

    /**
     * Select a stage
     */
    selectStage(stageId: string): void {
        this.selectedStageId = stageId;
        this.render();
        
        if (this.onStageSelectCallback) {
            this.onStageSelectCallback(stageId);
        }

        appLogger.debug('Stage selected', { stageId });
    }

    /** Shows which example is loaded, or none. */
    setExample(id: string | null): void {
        const select = this.element.querySelector<HTMLSelectElement>('#example-select');
        if (select) select.value = id ?? '';
    }

    /**
     * Update stage status
     */
    updateStageStatus(stageId: string, status: StageStatus): void {
        const stage = this.stages.find(s => s.id === stageId);
        if (stage) {
            stage.status = status;
            this.render();
        }
    }

    /**
     * Reset all stages to pending
     */
    reset(): void {
        this.stages.forEach(stage => stage.status = 'pending');
        this.selectedStageId = 'load';
        this.batchResults = [];
        this.render();
        this.renderBatchResults();
    }

    /**
     * Display batch test results
     */
    displayBatchResults(results: BatchTestResult[]): void {
        this.batchResults = results;
        this.renderBatchResults();
    }

    private renderBatchResults(): void {
        const resultsContainer = this.element.querySelector('#batch-results');
        if (!resultsContainer) return;

        if (this.batchResults.length === 0) {
            resultsContainer.innerHTML = '<p class="batch-empty">No batch tests run yet</p>';
            return;
        }

        const successCount = this.batchResults.filter(r => r.success).length;
        const failCount = this.batchResults.length - successCount;

        const resultsHTML = `
            <div class="batch-summary">
                <h4>Batch Test Results</h4>
                <div class="batch-stats">
                    <span class="stat success">✓ ${successCount} passed</span>
                    <span class="stat failed">✗ ${failCount} failed</span>
                    <span class="stat total">Total: ${this.batchResults.length}</span>
                </div>
            </div>
            <div class="batch-results-list">
                ${this.batchResults.map(result => `
                    <div class="batch-result-item ${result.success ? 'success' : 'failed'}">
                        <div class="result-header">
                            <span class="result-icon">${result.success ? '✓' : '✗'}</span>
                            <span class="result-name">${escapeHtml(result.meshName)}</span>
                            ${!result.success ? `<span class="result-stage">Failed at: ${result.failedStage}</span>` : ''}
                        </div>
                        ${result.summary ? `<div class="result-stats">${escapeHtml(result.summary)}</div>` : ''}
                        ${result.error ? `
                            <div class="result-error">${escapeHtml(result.error)}</div>
                        ` : ''}
                    </div>
                `).join('')}
            </div>
        `;

        resultsContainer.innerHTML = resultsHTML;
    }

    /**
     * Get selected stage ID
     */
    getSelectedStageId(): string | null {
        return this.selectedStageId;
    }

    /**
     * Check if in batch mode
     */
    isBatchMode(): boolean {
        return this.batchMode;
    }

    /**
     * Register callbacks
     */
    onStageSelect(callback: (stageId: string) => void): void {
        this.onStageSelectCallback = callback;
    }

    onExecute(callback: () => void): void {
        this.onExecuteCallback = callback;
    }

    onExecuteAll(callback: () => void): void {
        this.onExecuteAllCallback = callback;
    }

    onBatchTest(callback: () => void): void {
        this.onBatchTestCallback = callback;
    }

    onExample(callback: (id: string) => void): void {
        this.onExampleCallback = callback;
    }

    /** Fraction done of the running stage, in its button; null once finished */
    setProgress(fraction: number | null): void {
        const button = this.element.querySelector<HTMLElement>('.pipeline-stage.active');
        if (button) button.style.setProperty('--progress', `${Math.round((fraction ?? 0) * 100)}%`);
    }

    destroy(): void {
        this.element.remove();
    }
}
