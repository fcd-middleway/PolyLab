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
    obj: string;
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
}

export interface LoadedSource {
    info: SourceInfo;
    parts: MeshPart[];
    textures: TextureImage[];
    /** Images named by the MTL file but not provided. */
    missing: string[];
    textureBytes: number;
    size: [number, number, number];
}

export interface CompressOptions {
    positionBits: number;
    uvBits: number;
    metric: string;
    textureFloor: number;
    linkComponents: boolean;
    perceptual: boolean;
}

export interface CompressionReport {
    vertices: number; faces: number; waves: number; packets: number;
    headerBytes: number; meshBytes: number; textureBytes: number; totalBytes: number;
}

export interface StreamHeader {
    vertices: number; faces: number;
    meshPackets: number; texturePackets: number;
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
    /** Number of packets applied: meshDone + textureDone. */
    level: number; meshDone: number; textureDone: number;
    finished: boolean;
    vertices: number; faces: number;
    /** Null when the geometry did not change. */
    parts: MeshPart[] | null;
    /** Only the textures that changed. */
    textures: TextureImage[];
}
