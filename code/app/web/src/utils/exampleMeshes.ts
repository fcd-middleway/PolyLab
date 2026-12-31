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

/** Small enough to be kept in the code. */
const MATERIALS = import.meta.glob('../../../../../test-assets/wall-e/*.mtl', { query: '?raw', import: 'default' }) as Record<string, () => Promise<string>>;
const wallE = async () => [
    ...await fetched('/wall-e/')(),
    ...await Promise.all(Object.entries(MATERIALS).map(async ([path, text]) => new File([await text()], path.split('/').pop()!)))
];

type Point = [number, number, number];

/** Collects vertices and faces (indices from 0) as OBJ text. */
class Builder {
    private count = 0;
    private lines = { v: [] as string[], f: [] as string[] };
    /** Text already joined: a large mesh does not fit in one string. */
    private pieces = { v: [] as string[], f: [] as string[] };

    private add(kind: 'v' | 'f', line: string): void {
        if (this.lines[kind].push(line) >= 100000) this.flush(kind);
    }
    private flush(kind: 'v' | 'f'): void {
        if (this.lines[kind].length) this.pieces[kind].push(this.lines[kind].join('\n') + '\n');
        this.lines[kind] = [];
    }

    vertex(p: Point): number {
        this.add('v', `v ${p[0].toFixed(6)} ${p[1].toFixed(6)} ${p[2].toFixed(6)}`);
        return this.count++;
    }
    face(...ids: number[]): void {
        this.add('f', `f ${ids.map((i) => i + 1).join(' ')}`);
    }
    /** Edges without face. */
    wire(...ids: number[]): void {
        this.add('f', `l ${ids.map((i) => i + 1).join(' ')}`);
    }
    /** Quads over a grid of `n` by `k` points. `id` may close it by returning known points. */
    quads(n: number, k: number, id: (i: number, j: number) => number): void {
        for (let i = 0; i < n; i++) for (let j = 0; j < k; j++) this.face(id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
    }
    parts(): string[] {
        this.flush('v');
        this.flush('f');
        return [...this.pieces.v, ...this.pieces.f];
    }
}

const TAU = 2 * Math.PI;
const generated = (name: string, build: (b: Builder) => void | Promise<void>) => async () => {
    const b = new Builder();
    await build(b);
    return [new File(b.parts(), `${name}.obj`)];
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

/** Truncated octahedra that fill space, twisted: three walls meet at every edge. */
function foam(b: Builder): void {
    const known = new Map<string, number>();
    const twist = (p: Point): Point => {
        const a = p[1] * 0.12;
        const r = 1 + 0.25 * Math.cos(p[1] * 0.35);
        return [(p[0] * Math.cos(a) - p[2] * Math.sin(a)) * r, p[1], (p[0] * Math.sin(a) + p[2] * Math.cos(a)) * r];
    };
    const at = (p: Point) => {
        const key = p.map((x) => Math.round(x * 1000)).join();
        if (!known.has(key)) known.set(key, b.vertex(twist(p)));
        return known.get(key)!;
    };
    const walls = new Set<string>();
    // Walls of a cell: squares across the axes, hexagons across the diagonals.
    const sides: Point[] = [];
    for (const s of [2, -2]) sides.push([s, 0, 0], [0, s, 0], [0, 0, s]);
    for (const x of [1, -1]) for (const y of [1, -1]) for (const z of [1, -1]) sides.push([x, y, z]);
    const corners: Point[] = [];
    for (const [i, j, k] of [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]) {
        for (const one of [1, -1]) for (const two of [2, -2]) {
            const p: Point = [0, 0, 0];
            [p[i], p[j], p[k]] = [0, one, two];
            corners.push(p);
        }
    }
    const cell = (o: Point) => {
        for (const n of sides) {
            const length = dot(n, n);
            const reach = length === 4 ? 4 : 3;
            const centre = n.map((x, a) => o[a] + (x * reach) / length) as Point;
            const key = centre.map((x) => x.toFixed(2)).join();
            if (walls.has(key)) continue;
            walls.add(key);
            const u = unit(cross(n, Math.abs(n[0]) > 1.5 || Math.abs(n[1]) < 0.5 ? [0, 1, 0] : [1, 0, 0]));
            const w = cross(unit(n), u);
            const ring = corners.filter((c) => Math.abs(dot(c, n) - reach) < 1e-6)
                .map((c) => ({ c, angle: Math.atan2(dot(sub(c, sub(centre, o)), w), dot(sub(c, sub(centre, o)), u)) }))
                .sort((p, q) => p.angle - q.angle).map(({ c }) => [0, 1, 2].map((a) => c[a] + o[a]) as Point);
            // Each sector, from the centre to a side, becomes a grid.
            const steps = 6;
            ring.forEach((p, i) => {
                const q = ring[(i + 1) % ring.length];
                const id = (r: number, t: number) => {
                    const f = r / steps, g = r ? t / r : 0;
                    return at([0, 1, 2].map((a) => centre[a] + f * (p[a] + g * (q[a] - p[a]) - centre[a])) as Point);
                };
                for (let r = 0; r < steps; r++) for (let t = 0; t <= r; t++) {
                    b.face(id(r, t), id(r + 1, t), id(r + 1, t + 1));
                    if (t < r) b.face(id(r, t), id(r + 1, t + 1), id(r, t + 1));
                }
            });
        }
    };
    for (let x = -1; x <= 1; x++) for (let y = -2; y <= 2; y++) for (let z = -1; z <= 1; z++) {
        cell([4 * x, 4 * y, 4 * z]);
        if (x < 1 && y < 2 && z < 1) cell([4 * x + 2, 4 * y + 2, 4 * z + 2]);
    }
}
const dot = (a: Point, b: Point) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const sub = (a: Point, b: Point): Point => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];

/** Sierpinski pyramid: solids that only touch at their tips. */
function pyramid(b: Builder): void {
    const known = new Map<string, number>();
    const at = (p: Point) => {
        const key = p.map((x) => Math.round(x * 10000)).join();
        if (!known.has(key)) known.set(key, b.vertex(p));
        return known.get(key)!;
    };
    const middle = (p: Point, q: Point) => p.map((x, i) => (x + q[i]) / 2) as Point;
    const split = (t: Point[], depth: number): void => {
        if (depth > 0) {
            t.forEach((p) => split(t.map((q) => middle(p, q)), depth - 1));
            return;
        }
        const [i, j, k, l] = t.map(at);
        b.face(i, j, k);
        b.face(i, k, l);
        b.face(i, l, j);
        b.face(j, l, k);
    };
    const s = Math.sqrt(3);
    split([[0, 2 * Math.SQRT2 - 1, 0], [0, -1, 2], [s, -1, -1], [-s, -1, -1]], 7);
}

/** Jellyfish: an open bell, crossing membranes inside it, a one-sided collar and bare threads. */
function jellyfish(b: Builder): void {
    const around = 96, down = 30;
    const bell = (i: number, j: number): Point => {
        const [a, h] = [(i / around) * TAU, (j / down) * 1.9];
        const r = 2 * Math.sin(Math.min(h, 1.75)) * (1 + 0.05 * Math.cos(12 * a) * (j / down));
        return [r * Math.cos(a), 1.7 * Math.cos(h) + 0.6, r * Math.sin(a)];
    };
    const top = b.vertex(bell(0, 0));
    const ids = Array.from({ length: down + 1 }, (_, j) => Array.from({ length: around }, (_, i) => (j ? b.vertex(bell(i, j)) : top)));
    for (let i = 0; i < around; i++) {
        b.face(top, ids[1][(i + 1) % around], ids[1][i]);
        for (let j = 1; j < down; j++) b.face(ids[j][i], ids[j][(i + 1) % around], ids[j + 1][(i + 1) % around], ids[j + 1][i]);
    }
    // Six membranes hang from the bell and meet along the axis.
    const inner = 12;
    const axis = Array.from({ length: down + 1 }, (_, j) => (j ? b.vertex([0, 2.3 - (j / down) * 4, 0]) : top));
    for (let m = 0; m < 6; m++) {
        const i = m * (around / 6);
        const row = (j: number) => {
            const [p, y] = [bell(i, j), 2.3 - (j / down) * 4];
            return Array.from({ length: inner + 1 }, (_, k) => {
                if (j === 0) return top;
                if (k === 0) return axis[j];
                if (k === inner) return ids[j][i];
                const f = k / inner, sway = 0.12 * Math.sin(f * Math.PI) * Math.sin(j * 0.6);
                return b.vertex([p[0] * f - p[2] * sway, y + (p[1] - y) * f * f, p[2] * f + p[0] * sway]);
            });
        };
        let above = row(0);
        for (let j = 1; j <= down; j++) {
            const below = row(j);
            for (let k = 0; k < inner; k++) {
                if (j === 1) b.face(top, below[k], below[k + 1]);
                else b.face(above[k], below[k], below[k + 1], above[k + 1]);
            }
            above = below;
        }
    }
    // Threads: edges without any face, from the rim.
    for (let i = 0; i < around; i += 3) {
        const p = bell(i, down);
        const thread = [ids[down][i]];
        for (let k = 1; k <= 40; k++) {
            const sway = 0.15 * Math.sin(k * 0.35 + i) * (k / 40);
            thread.push(b.vertex([p[0] * (1 - k * 0.008) + sway, p[1] - k * 0.1 * (1 + 0.3 * Math.sin(i)), p[2] * (1 - k * 0.008) + sway * Math.cos(i)]));
        }
        b.wire(...thread);
    }
    // A Möbius strip floats around, apart from the rest.
    const [n, k] = [180, 6];
    const strip: number[] = [];
    for (let i = 0; i < n; i++) for (let j = 0; j <= k; j++) {
        const [a, w] = [(i / n) * TAU, ((j / k) * 2 - 1) * 0.3];
        const r = 3 + w * Math.cos(a / 2);
        strip.push(b.vertex([r * Math.cos(a), w * Math.sin(a / 2) + 0.2 * Math.sin(3 * a), r * Math.sin(a)]));
    }
    b.quads(n, k, (i, j) => (i === n ? k - j : i * (k + 1) + j) + strip[0]);
}

/** Pseudo-random value in 0..1 of a point with integer coordinates. */
function hash(x: number, y: number, z: number): number {
    let h = Math.imul(x, 374761393) ^ Math.imul(y, 668265263) ^ Math.imul(z, 1274126177);
    h = Math.imul(h ^ (h >>> 13), 1103515245);
    return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}
function noise([x, y, z]: Point): number {
    const [i, j, k] = [Math.floor(x), Math.floor(y), Math.floor(z)];
    const s = (t: number) => t * t * (3 - 2 * t);
    const [u, v, w] = [s(x - i), s(y - j), s(z - k)];
    const mix = (a: number, b: number, t: number) => a + (b - a) * t;
    const edge = (dy: number, dz: number) => mix(hash(i, j + dy, k + dz), hash(i + 1, j + dy, k + dz), u);
    return mix(mix(edge(0, 0), edge(1, 0), v), mix(edge(0, 1), edge(1, 1), v), w);
}

/** A planet with mountains: two million vertices. */
async function planet(b: Builder): Promise<void> {
    const [n, k] = [2000, 1000];
    const at = (a: number, h: number): Point => {
        const p: Point = [Math.sin(h) * Math.cos(a), Math.cos(h), Math.sin(h) * Math.sin(a)];
        let height = 0;
        for (let o = 0, size = 1.5, weight = 1; o < 9; o++, size *= 2.03, weight *= 0.5) {
            const v = noise(p.map((x) => x * size + 50) as Point);
            height += weight * (o < 2 ? v : 1 - Math.abs(2 * v - 1));
        }
        // Flat seas, steep land.
        const r = 1 + 0.12 * Math.max(0, height - 0.95) ** 1.5;
        return p.map((x) => x * r) as Point;
    };
    const top = b.vertex(at(0, 0));
    for (let j = 1; j < k; j++) {
        for (let i = 0; i < n; i++) b.vertex(at((i / n) * TAU, (j / k) * Math.PI));
        // Lets the page breathe.
        if (j % 20 === 0) await new Promise((resolve) => setTimeout(resolve));
    }
    const bottom = b.vertex(at(0, Math.PI));
    const id = (i: number, j: number) => 1 + (j - 1) * n + (i % n);
    for (let i = 0; i < n; i++) {
        b.face(top, id(i + 1, 1), id(i, 1));
        b.face(bottom, id(i, k - 1), id(i + 1, k - 1));
        for (let j = 1; j < k - 1; j++) {
            b.face(id(i, j), id(i + 1, j), id(i + 1, j + 1));
            b.face(id(i, j), id(i + 1, j + 1), id(i, j + 1));
        }
    }
}

export const EXAMPLES: ExampleMesh[] = [
    { id: 'wall-e', icon: '🤖', name: 'Wall-E', traits: 'Textured, 121 separate parts, some non-manifold', files: wallE },
    { id: 'dragon', icon: '🐉', name: 'Dragon, 23k vertices', traits: 'Scanned object, triangles, with non-manifold edges', files: fetched('dragon-23k') },
    { id: 'dragon-large', icon: '🐲', name: 'Dragon, 401k vertices', traits: 'Large mesh to compress (coordinates already rounded to 12 bits)', files: fetched('dragon-437k'), packed: true },
    { id: 'dragon-stream', icon: '📡', name: 'Large dragon, compressed', traits: 'Already compressed (33 MB → 859 KB), streamed from its web address', files: fetched('dragon-437k'), url: address('dragon-437k') },
    { id: 'knot', icon: '🪢', name: 'Knot', traits: 'Quads, closed surface with one handle', files: generated('knot', knot) },
    { id: 'honeycomb', icon: '🐝', name: 'Honeycomb', traits: 'Hexagons, open surface with holes', files: generated('honeycomb', honeycomb) },
    { id: 'klein', icon: '🍶', name: 'Klein bottle', traits: 'Closed surface with a single side', files: generated('klein-bottle', klein) },
    { id: 'book', icon: '📖', name: 'Book', traits: 'Non-manifold: eight pages share each spine edge', files: generated('book', book) },
    { id: 'swarm', icon: '🫧', name: 'Swarm', traits: '200 separate rings and balls', files: generated('swarm', swarm) },
    { id: 'foam', icon: '🧽', name: 'Foam', traits: 'Strongly non-manifold: cells share their walls, three or more faces per edge', files: generated('foam', foam) },
    { id: 'pyramid', icon: '🔺', name: 'Sierpinski pyramid', traits: 'Non-manifold: 16,384 solids that only touch at their tips', files: generated('sierpinski-pyramid', pyramid) },
    { id: 'jellyfish', icon: '🪼', name: 'Jellyfish', traits: 'Everything at once: borders, crossing membranes, bare threads, one-sided strip', files: generated('jellyfish', jellyfish) },
    { id: 'planet', icon: '🪐', name: 'Planet, 2M vertices', traits: 'Very large mesh, generated here: compression takes a minute or two', files: generated('planet', planet) },
];
