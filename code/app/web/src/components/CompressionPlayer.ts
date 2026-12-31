import type { UIComponent } from '../types/ui.types';
import type { StreamState } from '../utils/compressionTypes';
import { formatBytes } from '../utils/format';

export interface PlayerCallbacks {
    onPlayPause: () => void;
    /** Moves forward or back by one step, see `step`. */
    onStep: (direction: 1 | -1) => void;
    /** Goes to an absolute level; Infinity is the full model. */
    onSeek: (level: number) => void;
}

/** Playback controls of a compressed file: play, step, level of detail, bandwidth. */
export class CompressionPlayer implements UIComponent {
    element: HTMLElement;
    private slider: HTMLInputElement;
    private dragging = false;

    constructor(private callbacks: PlayerCallbacks) {
        this.element = document.createElement('div');
        this.element.className = 'compression-player';
        this.element.innerHTML = `
            <div class="player-row">
                <button class="player-btn" id="player-start" title="Back to the base mesh">⏮</button>
                <button class="player-btn" id="player-prev" title="Step back">◀</button>
                <button class="player-btn player-btn-main" id="player-play" title="Stream">▶</button>
                <button class="player-btn" id="player-next" title="Step forward">▶|</button>
                <button class="player-btn" id="player-end" title="Full model">⏭</button>
                <div class="player-track">
                    <div class="player-received" id="player-received"></div>
                    <input type="range" id="player-level" min="0" max="1" value="0" step="1" aria-label="Level of detail" />
                </div>
                <label class="player-rate">Step
                    <select id="player-step" class="batch-select">
                        <option value="1">1 edge</option>
                        <option value="10">10 edges</option>
                        <option value="100">100 edges</option>
                        <option value="1000">1,000 edges</option>
                        <option value="level" selected>1 level</option>
                    </select>
                </label>
                <label class="player-rate">Bandwidth
                    <select id="player-rate" class="batch-select">
                        <option value="auto" selected>Auto (6 s)</option>
                        <option value="10000">10 KB/s</option>
                        <option value="50000">50 KB/s</option>
                        <option value="250000">250 KB/s</option>
                        <option value="1000000">1 MB/s</option>
                        <option value="Infinity">Unlimited</option>
                    </select>
                </label>
            </div>
            <div class="player-info" id="player-info"></div>
        `;
        const on = (id: string, action: () => void) => this.get(id).addEventListener('click', action);
        on('player-start', () => callbacks.onSeek(0));
        on('player-prev', () => callbacks.onStep(-1));
        on('player-play', () => callbacks.onPlayPause());
        on('player-next', () => callbacks.onStep(1));
        on('player-end', () => callbacks.onSeek(Infinity));
        this.slider = this.get('player-level') as HTMLInputElement;
        this.slider.addEventListener('input', () => {
            this.dragging = true;
            this.callbacks.onSeek(Number(this.slider.value));
        });
        this.slider.addEventListener('change', () => { this.dragging = false; });
        this.hide();
    }

    private get(id: string): HTMLElement {
        return this.element.querySelector(`#${id}`)!;
    }

    /** Simulated network speed, in bytes per second. */
    /** `total` is the size of the file, that the automatic bandwidth sends in six seconds. */
    bytesPerSecond(total: number): number {
        const value = (this.get('player-rate') as HTMLSelectElement).value;
        return value === 'auto' ? total / 6 : Number(value);
    }

    /** Edges expanded by one step, or a whole level of detail. */
    get step(): number | 'level' {
        const value = (this.get('player-step') as HTMLSelectElement).value;
        return value === 'level' ? value : Number(value);
    }

    hide(): void { this.element.style.display = 'none'; }
    show(): void { this.element.style.display = ''; }

    setPlaying(playing: boolean): void {
        const button = this.get('player-play');
        button.textContent = playing ? '⏸' : '▶';
        button.title = playing ? 'Pause' : 'Stream';
    }

    update(s: StreamState): void {
        const h = s.header;
        const levels = h ? h.meshPackets + h.texturePackets : 1;
        this.slider.max = String(levels);
        if (!this.dragging) this.slider.value = String(s.level);
        this.get('player-received').style.width = `${s.total ? (100 * s.received) / s.total : 0}%`;
        if (!h) {
            this.get('player-info').textContent = `Waiting for the header… ${formatBytes(s.received)} of ${formatBytes(s.total)}`;
            return;
        }
        this.get('player-info').textContent = [
            `Level ${s.level}/${levels}`,
            `Mesh ${s.meshDone}/${h.meshPackets}${s.wave ? ` + ${s.wave[0].toLocaleString()} of ${s.wave[1].toLocaleString()} edges` : ''}`,
            ...(h.texturePackets ? [`Texture ${s.textureDone}/${h.texturePackets}`] : []),
            `${formatBytes(s.consumed)} of ${formatBytes(s.total)}`,
            `${s.vertices.toLocaleString()} of ${h.vertices.toLocaleString()} vertices`,
        ].join('  ·  ');
    }

    render(): void { /* Built once by the constructor. */ }
    destroy(): void { this.element.remove(); }
}
