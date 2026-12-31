/** Data exchanged with the compression worker. */

export interface RawImage { width: number; height: number; rgba: Uint8Array }
export interface TextureImage extends RawImage { index: number }

/** Triangles drawn with one texture (-1: none), in display coordinates. */
export interface MeshPart {
    texture: number;
    positions: Float32Array;
    normals: Float32Array;
    uvs: Float32Array;
    indices: Uint32Array;
}

export interface SourceFiles {
    obj: Blob;
    mtls: string[];
    images: { name: string; blob: Blob }[];
}

export interface SourceInfo {
    vertices: number; faces: number; edges: number;
    triangles: number; quads: number; polygons: number;
    hasUvs: boolean;
    materials: string[]; materialLibs: string[];
    components: number;
    mergedVertices: number; removedFaces: number; splitFaces: number;
    borderEdges: number; complexEdges: number; isolatedEdges: number;
    /** Largest connected components, as sub-meshes. */
    parts: MeshComponent[];
    kinds: Record<'Closed' | 'Bordered' | 'NonManifold' | 'Wire', number>;
}

export interface MeshComponent {
    kind: 'closed' | 'bordered' | 'nonManifold' | 'wire';
    vertices: number; edges: number; faces: number;
    holes: number; complexEdges: number; complexVertices: number;
    genus: number | null;
    flippedEdges: number;
    /** Box in display coordinates. */
    from: number[]; to: number[];
}

export interface LoadedSource {
    info: SourceInfo;
    parts: MeshPart[];
    textures: TextureImage[];
    /** Images named by the MTL file but not provided. */
    missing: string[];
    textureBytes: number;
    /** The original is too large to be shown in full: `parts` is a lighter version. */
    preview: boolean;
    size: [number, number, number];
}

export interface CompressOptions {
    positionBits: number;
    uvBits: number;
    metric: string;
    textureFloor: number;
    /** Vertices at the same position become one. Without it, the connectivity of the file is kept as it is. */
    mergeVertices: boolean;
    linkComponents: boolean;
    lossless: boolean;
    /** Interleaving of mesh and texture packets. */
    multiplex: 'Thesis' | 'Gain' | 'Proportional';
}

export interface CompressionReport {
    vertices: number; faces: number; waves: number; levels: number; packets: number;
    /** Duration of each phase, in milliseconds. */
    phases: Record<string, number>;
    headerBytes: number; meshBytes: number; textureBytes: number; totalBytes: number;
    /** Bits spent on the vertices to split, on positions, on edges and faces, on texture coordinates. */
    parts: number[];
}

export interface StreamHeader {
    vertices: number; faces: number;
    meshPackets: number; waves: number; texturePackets: number;
    lossless: boolean;
    /** Packets applied at the end of each level of detail, in increasing order. */
    levels: number[];
    positionBits: number; uvBits: number; hasUv: boolean;
    min: number[]; max: number[];
    textures: string[];
    materialTextures: number[];
}

export interface StreamState {
    header: StreamHeader | null;
    size: [number, number, number];
    /** Bytes: whole file, arrived, used by the displayed level. */
    total: number; received: number; consumed: number;
    /** Decoding stopped for lack of data. */
    waiting: boolean;
    /** Whether everything has arrived from the network, and what went wrong with it. */
    complete: boolean; networkError: string;
    /** Time spent decoding up to this state, without display. */
    decodeMs: number;
    /** Number of packets applied: meshDone + textureDone. */
    level: number; meshDone: number; textureDone: number;
    /** Vertices split and to split in the current wave, or null between two waves. */
    wave: [number, number] | null;
    finished: boolean;
    vertices: number; faces: number;
    /** Null when the geometry did not change. */
    parts: MeshPart[] | null;
    /** Only the textures that changed. */
    textures: TextureImage[];
}

/** Texture number of the solids that show isolated vertices and edges without face. */
export const SKELETON = -2;
