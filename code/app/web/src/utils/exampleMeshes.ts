/** Example models with different characteristics. Those that are not files are generated. */

export interface ExampleMesh {
    id: string;
    icon: string;
    name: string;
    /** What makes it interesting for compression. */
    traits: string;
    files: () => Promise<File[]>;
    /** Stored compressed: decoded first, to serve as a mesh to compress. */
    packed?: boolean;
    /** Compressed file to stream from its address, instead of `files`. */
    url?: () => Promise<string>;
}

const ASSETS = import.meta.glob([
    '../../../../../test-assets/wall-e/*.obj',
    '../../../../../test-assets/wall-e/*.mtl',
    '../../../../../test-assets/wall-e/Material*.png',
    '../../../../../test-assets/examples/*.{obj,plyc}',
], { query: '?url', import: 'default' }) as Record<string, () => Promise<string>>;

const address = (part: string) => async () => {
    const [, url] = Object.entries(ASSETS).find(([path]) => path.includes(part))!;
    return new URL(await url(), document.baseURI).href;
};
const fetched = (part: string) => () => Promise.all(Object.entries(ASSETS).filter(([path]) => path.includes(part)).map(async ([path, url]) => {
    const response = await fetch(await url());
    if (!response.ok) throw new Error(`Cannot load ${path}`);
    return new File([await response.blob()], path.split('/').pop()!);
}));

type Point = [number, number, number];

/** Collects vertices and faces (indices from 0) as OBJ text. */
class Builder {
    private v: string[] = [];
    private f: string[] = [];

    vertex(p: Point): number {
        this.v.push(`v ${p.map((x) => x.toFixed(6)).join(' ')}`);
        return this.v.length - 1;
    }
    face(...ids: number[]): void {
        this.f.push(`f ${ids.map((i) => i + 1).join(' ')}`);
    }
    /** Quads over a grid of `n` by `k` points. `id` may close it by returning known points. */
    quads(n: number, k: number, id: (i: number, j: number) => number): void {
        for (let i = 0; i < n; i++) for (let j = 0; j < k; j++) this.face(id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
    }
    toString(): string { return [...this.v, ...this.f].join('\n') + '\n'; }
}

const TAU = 2 * Math.PI;
const generated = (name: string, build: (b: Builder) => void) => async () => {
    const b = new Builder();
    build(b);
    return [new File([b.toString()], `${name}.obj`)];
};

/** A tube around a closed curve. */
function tube(b: Builder, curve: (t: number) => Point, radius: number, n: number, k: number): void {
    const ids: number[] = [];
    for (let i = 0; i < n; i++) {
        const [p, q] = [curve(i / n), curve((i + 0.5) / n)];
        const d = unit([q[0] - p[0], q[1] - p[1], q[2] - p[2]]);
        const u = unit(cross(d, p));
        const w = cross(d, u);
        for (let j = 0; j < k; j++) {
            const [c, s] = [Math.cos((j / k) * TAU) * radius, Math.sin((j / k) * TAU) * radius];
            ids.push(b.vertex([0, 1, 2].map((a) => p[a] + c * u[a] + s * w[a]) as Point));
        }
    }
    b.quads(n, k, (i, j) => ids[(i % n) * k + (j % k)]);
}
const cross = (a: Point, b: Point): Point => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (a: Point): Point => {
    const l = Math.hypot(...a) || 1;
    return [a[0] / l, a[1] / l, a[2] / l];
};

function knot(b: Builder): void {
    tube(b, (t) => {
        const r = 2 + Math.cos(3 * t * TAU);
        return [r * Math.cos(2 * t * TAU), r * Math.sin(2 * t * TAU), 1.2 * Math.sin(3 * t * TAU)];
    }, 0.45, 400, 24);
}

/** Honeycomb bent into a wavy sheet: hexagons, with an outer border and round holes. */
function honeycomb(b: Builder): void {
    const known = new Map<string, number>();
    const at = (x: number, y: number) => {
        const key = `${x.toFixed(3)},${y.toFixed(3)}`;
        if (!known.has(key)) known.set(key, b.vertex([x, y, 1.5 * Math.sin(x * 0.25) * Math.cos(y * 0.3)]));
        return known.get(key)!;
    };
    const holes = [[10, 9, 3], [27, 22, 4.5], [30, 8, 2.5], [9, 24, 2]];
    for (let row = 0; row < 21; row++) {
        for (let col = 0; col < 23; col++) {
            const [cx, cy] = [(col + (row % 2) / 2) * Math.sqrt(3), row * 1.5];
            if (holes.some(([x, y, r]) => Math.hypot(cx - x, cy - y) < r)) continue;
            b.face(...[0, 1, 2, 3, 4, 5].map((k) => at(cx + Math.sin((k * TAU) / 6), cy + Math.cos((k * TAU) / 6))).reverse());
        }
    }
}

/** Figure-8 Klein bottle: closed, but with a single side. */
function klein(b: Builder): void {
    // Half a step of offset keeps points away from the line where the surface crosses itself.
    const [n, k] = [160, 48];
    for (let i = 0; i < n; i++) {
        for (let j = 0; j < k; j++) {
            const [u, v] = [(i / n) * TAU, ((j + 0.5) / k) * TAU];
            const r = 2.5 + Math.cos(u / 2) * Math.sin(v) - Math.sin(u / 2) * Math.sin(2 * v);
            b.vertex([r * Math.cos(u), r * Math.sin(u), Math.sin(u / 2) * Math.sin(v) + Math.cos(u / 2) * Math.sin(2 * v)]);
        }
    }
    // After one turn, the section comes back upside down.
    b.quads(n, k, (i, j) => (i === n ? k - 1 - (j % k) : i * k + (j % k)));
}

/** Pages of a book bound along one spine: every spine edge has eight faces. */
function book(b: Builder): void {
    const rows = 40, columns = 24, pages = 8;
    const spine = Array.from({ length: rows + 1 }, (_, i) => b.vertex([0, (i / rows) * 4 - 2, 0]));
    for (let p = 0; p < pages; p++) {
        const angle = (p / (pages - 1)) * Math.PI;
        const ids: number[] = [];
        for (let i = 0; i <= rows; i++) {
            for (let j = 1; j <= columns; j++) {
                const [d, bend] = [(j / columns) * 3, angle + 0.35 * Math.sin((j / columns) * 3)];
                ids.push(b.vertex([d * Math.cos(bend), (i / rows) * 4 - 2, d * Math.sin(bend)]));
            }
        }
        b.quads(rows, columns, (i, j) => (j === 0 ? spine[i] : ids[i * columns + j - 1]));
    }
}

/** Many small separate rings and balls. */
function swarm(b: Builder): void {
    for (let c = 0; c < 200; c++) {
        // Golden spiral, so that the parts are spread evenly.
        const y = 1 - (2 * c + 1) / 200;
        const [r, a] = [Math.sqrt(1 - y * y), c * 2.39996];
        const o: Point = [5 * r * Math.cos(a), 5 * y, 5 * r * Math.sin(a)];
        const size = 0.18 + 0.12 * ((c * 7) % 5) / 4;
        if (c % 2) {
            const ids: number[] = [];
            for (let i = 0; i < 12; i++) for (let j = 0; j < 8; j++) {
                const s = size * (1 + 0.4 * Math.cos((j / 8) * TAU));
                ids.push(b.vertex([o[0] + s * Math.cos((i / 12) * TAU), o[1] + s * Math.sin((i / 12) * TAU), o[2] + size * 0.4 * Math.sin((j / 8) * TAU)]));
            }
            b.quads(12, 8, (i, j) => ids[(i % 12) * 8 + (j % 8)]);
        } else {
            const top = b.vertex([o[0], o[1] + size, o[2]]);
            const ids: number[] = [];
            for (let i = 1; i < 8; i++) for (let j = 0; j < 12; j++) {
                const s = size * Math.sin((i / 16) * TAU);
                ids.push(b.vertex([o[0] + s * Math.cos((j / 12) * TAU), o[1] + size * Math.cos((i / 16) * TAU), o[2] - s * Math.sin((j / 12) * TAU)]));
            }
            const bottom = b.vertex([o[0], o[1] - size, o[2]]);
            b.quads(6, 12, (i, j) => ids[i * 12 + (j % 12)]);
            for (let j = 0; j < 12; j++) {
                b.face(top, ids[j], ids[(j + 1) % 12]);
                b.face(bottom, ids[72 + ((j + 1) % 12)], ids[72 + j]);
            }
        }
    }
}

export const EXAMPLES: ExampleMesh[] = [
    { id: 'wall-e', icon: '🤖', name: 'Wall-E', traits: 'Textured, 121 separate parts, some non-manifold', files: fetched('/wall-e/') },
    { id: 'dragon', icon: '🐉', name: 'Dragon, 23k vertices', traits: 'Scanned object, triangles, with non-manifold edges', files: fetched('dragon-23k') },
    { id: 'dragon-large', icon: '🐲', name: 'Dragon, 401k vertices', traits: 'Large mesh to compress (coordinates already rounded to 12 bits)', files: fetched('dragon-437k'), packed: true },
    { id: 'dragon-stream', icon: '📡', name: 'Large dragon, compressed', traits: 'Already compressed (33 MB → 859 KB), streamed from its web address', files: fetched('dragon-437k'), url: address('dragon-437k') },
    { id: 'knot', icon: '🪢', name: 'Knot', traits: 'Quads, closed surface with one handle', files: generated('knot', knot) },
    { id: 'honeycomb', icon: '🐝', name: 'Honeycomb', traits: 'Hexagons, open surface with holes', files: generated('honeycomb', honeycomb) },
    { id: 'klein', icon: '🍶', name: 'Klein bottle', traits: 'Closed surface with a single side', files: generated('klein-bottle', klein) },
    { id: 'book', icon: '📖', name: 'Book', traits: 'Non-manifold: eight pages share each spine edge', files: generated('book', book) },
    { id: 'swarm', icon: '🫧', name: 'Swarm', traits: '200 separate rings and balls', files: generated('swarm', swarm) },
];
