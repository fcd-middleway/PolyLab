import { SKELETON } from './compressionTypes';
import type { MeshPart, TextureImage } from './compressionTypes';

/** A model shown in the viewer as one mesh per texture. */
export class ViewerModel {
    private ids = new Map<number, string>();
    private images = new Map<number, TextureImage>();
    private visible = true;
    private offset = 0;

    constructor(private viewer: any, private prefix: string) {}

    get isEmpty(): boolean { return this.ids.size === 0; }

    setParts(parts: MeshPart[]): void {
        const present = new Set(parts.map((p) => p.texture));
        for (const [texture, id] of this.ids) {
            if (!present.has(texture)) {
                this.viewer.remove_mesh(id);
                this.ids.delete(texture);
            }
        }
        for (const part of parts) {
            const isNew = !this.ids.has(part.texture);
            const id = `${this.prefix}-${part.texture}`;
            this.viewer.set_textured_mesh(id, part.positions, part.normals, part.uvs, part.indices);
            if (isNew) {
                this.ids.set(part.texture, id);
                this.viewer.update_mesh_transform_matrix(id, this.offset, 0, 0, 0);
                this.viewer.set_mesh_visibility(id, this.visible);
                const image = this.images.get(part.texture);
                if (part.texture === SKELETON) this.viewer.set_mesh_texture(id, 1, 1, new Uint8Array([230, 120, 40, 255]));
                if (image) this.viewer.set_mesh_texture(id, image.width, image.height, image.rgba);
            }
        }
    }

    setTexture(image: TextureImage): void {
        this.images.set(image.index, image);
        const id = this.ids.get(image.index);
        if (id) this.viewer.set_mesh_texture(id, image.width, image.height, image.rgba);
    }

    setVisible(visible: boolean): void {
        this.visible = visible;
        this.ids.forEach((id) => this.viewer.set_mesh_visibility(id, visible));
    }

    setOffset(x: number): void {
        this.offset = x;
        this.ids.forEach((id) => this.viewer.update_mesh_transform_matrix(id, x, 0, 0, 0));
    }

    clear(): void {
        this.ids.forEach((id) => this.viewer.remove_mesh(id));
        this.ids.clear();
        this.images.clear();
    }
}
