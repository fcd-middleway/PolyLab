import type { UIComponent } from '../types/ui.types';
import type { StreamState } from '../utils/compressionTypes';
import { formatBytes, formatDuration } from '../utils/format';

export interface PlayerCallbacks {
    onPlayPause: () => void;
    /** Moves forward or back by one step, see `step`. */
    onStep: (direction: 1 | -1) => void;
    /** Goes to a number of packets; Infinity is the full model. */
    onSeek: (packets: number) => void;
}

/** Playback controls of a compressed file: play, step, level of detail, bandwidth. */
export class CompressionPlayer implements UIComponent {
    element: HTMLElement;
    private slider: HTMLInputElement;
    private dragging = false;
    /** Packets applied at the end of each level of detail, from the base mesh. */
    private ends: number[] = [0];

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
                        <option value="wave">1 wave</option>
                        <option value="level" selected>1 level</option>
                    </select>
                </label>
                <label class="player-rate">Bandwidth
                    <select id="player-rate" class="batch-select">
                        <option value="auto" selected>Auto</option>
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
            this.callbacks.onSeek(this.ends[Number(this.slider.value)]);
        });
        this.slider.addEventListener('change', () => { this.dragging = false; });
        this.hide();
    }

    private get(id: string): HTMLElement {
        return this.element.querySelector(`#${id}`)!;
    }

    /**
     * Largest speed, in bytes per second. When automatic, a local file of `total` bytes takes
     * six seconds, and one that comes from the network is shown as fast as it arrives.
     */
    bytesPerSecond(total: number, remote: boolean): number {
        const value = (this.get('player-rate') as HTMLSelectElement).value;
        if (value !== 'auto') return Number(value);
        return remote ? Infinity : total / 6;
    }

    /** Edges expanded by one step, or a whole wave or level of detail. */
    get step(): number | 'wave' | 'level' {
        const value = (this.get('player-step') as HTMLSelectElement).value;
        return value === 'level' || value === 'wave' ? value : Number(value);
    }

    /** Where one level forward or back leads from a number of packets, in packets. */
    neighbour(packets: number, partial: boolean, direction: 1 | -1): number {
        if (direction > 0) return this.ends.find((e) => e > packets) ?? packets;
        return this.ends.filter((e) => e < packets || (partial && e === packets)).pop() ?? 0;
    }

    hide(): void {
        this.element.style.display = 'none';
        this.get('player-info').textContent = '';
    }
    show(): void { this.element.style.display = ''; }

    setPlaying(playing: boolean): void {
        const button = this.get('player-play');
        button.textContent = playing ? '⏸' : '▶';
        button.title = playing ? 'Pause' : 'Stream';
    }

    /** `seconds` is the time spent receiving the file so far, if it was streamed from the start. */
    update(s: StreamState, seconds: number | null): void {
        const h = s.header;
        this.ends = [0, ...(h?.levels ?? [])];
        const levels = this.ends.length - 1;
        const level = this.ends.filter((e) => e <= s.level).length - 1;
        this.slider.max = String(Math.max(1, levels));
        if (!this.dragging) this.slider.value = String(level);
        this.get('player-received').style.width = `${s.total ? (100 * s.received) / s.total : 0}%`;
        const info = this.get('player-info');
        if (!h) {
            info.textContent = `Waiting for the first bytes… ${formatBytes(s.received)} of ${formatBytes(s.total)}`;
            return;
        }
        const between = s.level > this.ends[level] || s.wave;
        info.textContent = [
            `Level of detail ${level}/${levels}${between ? '+' : ''}`,
            `${s.vertices.toLocaleString()} of ${h.vertices.toLocaleString()} vertices`,
            `${formatBytes(s.consumed)} of ${formatBytes(s.total)} (${((100 * s.consumed) / Math.max(1, s.total)).toFixed(1)}%)`,
            ...(seconds !== null ? [`Received in ${formatDuration(seconds * 1000)}`] : []),
            `Decoded in ${formatDuration(s.decodeMs)}`,
        ].join('  ·  ');
        info.title = [
            `Waves of vertex splits: ${Math.min(s.meshDone, h.waves)} of ${h.waves}`,
            ...(s.wave ? [`Current wave: ${s.wave[0].toLocaleString()} of ${s.wave[1].toLocaleString()} splits`] : []),
            ...(h.texturePackets ? [`Texture packets: ${s.textureDone} of ${h.texturePackets}`] : []),
        ].join('\n');
    }

    render(): void { /* Built once by the constructor. */ }
    destroy(): void { this.element.remove(); }
}
