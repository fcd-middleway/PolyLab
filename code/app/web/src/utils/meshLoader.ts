/**
 * Mesh loading utilities
 * 
 * Handles file picker, drag & drop, and mesh loading from .obj files.
 */

import { meshLogger } from './logger';

/**
 * Callback type for mesh loading events
 */
export type MeshLoadCallback = (objContent: string, filename: string) => Promise<void>;

/**
 * Callback type for loading errors
 */
export type ErrorCallback = (error: string) => void;

/**
 * Create a hidden file input element for mesh loading
 * 
 * @param onLoad - Callback when file is loaded successfully
 * @param onError - Callback when loading fails
 * @returns The hidden file input element
 */
export function createFileInput(
    onLoad: MeshLoadCallback,
    onError: ErrorCallback
): HTMLInputElement {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = '.obj';
    input.style.display = 'none';

    input.addEventListener('change', async (e) => {
        const target = e.target as HTMLInputElement;
        const file = target.files?.[0];

        if (!file) {
            return;
        }

        try {
            await loadMeshFromFile(file, onLoad, onError);
        } finally {
            // Reset input so the same file can be loaded again
            input.value = '';
        }
    });

    return input;
}

/**
 * Load mesh from a File object
 * 
 * @param file - File object to load
 * @param onLoad - Callback when file is loaded successfully
 * @param onError - Callback when loading fails
 */
export async function loadMeshFromFile(
    file: File,
    onLoad: MeshLoadCallback,
    onError: ErrorCallback
): Promise<void> {
    meshLogger.debug('Starting file load', { filename: file.name, size: file.size });
    
    // Validate file extension
    if (!file.name.toLowerCase().endsWith('.obj')) {
        const error = `Invalid file type: ${file.name}. Only .obj files are supported.`;
        meshLogger.warn('Invalid file type', { filename: file.name });
        onError(error);
        return;
    }

    // Validate file size (max 50 MB)
    const maxSize = 50 * 1024 * 1024;
    if (file.size > maxSize) {
        const error = `File too large: ${(file.size / 1024 / 1024).toFixed(2)} MB. Maximum size is 50 MB.`;
        meshLogger.warn('File too large', { filename: file.name, sizeMB: (file.size / 1024 / 1024).toFixed(2) });
        onError(error);
        return;
    }

    try {
        meshLogger.debug('Reading file content...', { filename: file.name });
        const content = await readFileAsText(file);
        meshLogger.debug('File content read successfully', { filename: file.name, contentSize: content.length });
        await onLoad(content, file.name);
    } catch (error) {
        const errorMsg = `Failed to read file: ${error instanceof Error ? error.message : String(error)}`;
        meshLogger.error('File read error', { filename: file.name, error: errorMsg });
        onError(errorMsg);
    }
}

/**
 * Read a file as text using FileReader
 * 
 * @param file - File to read
 * @returns Promise that resolves with file content
 */
function readFileAsText(file: File): Promise<string> {
    return new Promise((resolve, reject) => {
        const reader = new FileReader();

        reader.onload = (e) => {
            const content = e.target?.result;
            if (typeof content === 'string') {
                resolve(content);
            } else {
                reject(new Error('Failed to read file as text'));
            }
        };

        reader.onerror = () => {
            reject(new Error('FileReader error'));
        };

        reader.readAsText(file);
    });
}

/**
 * Setup drag and drop for a drop zone element
 * 
 * @param dropZone - Element to setup as drop zone
 * @param onLoad - Callback when file is dropped and loaded
 * @param onError - Callback when loading fails
 * @param filesHandler - Gives the handler taking all dropped files, if the project has one
 */
export function setupDropZone(
    dropZone: HTMLElement,
    onLoad: MeshLoadCallback,
    onError: ErrorCallback,
    filesHandler: () => ((files: File[]) => Promise<void>) | null = () => null
): void {
    // Prevent default drag behaviors
    ['dragenter', 'dragover', 'dragleave', 'drop'].forEach(eventName => {
        dropZone.addEventListener(eventName, (e) => {
            e.preventDefault();
            e.stopPropagation();
        });
    });

    // Visual feedback on drag
    dropZone.addEventListener('dragenter', () => {
        dropZone.classList.add('drag-over');
    });

    dropZone.addEventListener('dragleave', (e) => {
        // Only remove class if leaving the drop zone entirely
        if (e.target === dropZone) {
            dropZone.classList.remove('drag-over');
        }
    });

    // Handle drop
    dropZone.addEventListener('drop', async (e) => {
        dropZone.classList.remove('drag-over');

        const files = (e as DragEvent).dataTransfer?.files;
        if (!files || files.length === 0) {
            meshLogger.debug('Drop event with no files');
            return;
        }

        const handler = filesHandler();
        if (handler) {
            await handler(Array.from(files));
            return;
        }

        const file = files[0];
        meshLogger.info('File dropped', { filename: file.name, size: file.size });
        await loadMeshFromFile(file, onLoad, onError);
    });
    
    meshLogger.debug('Drop zone configured', { element: dropZone.tagName });
}
