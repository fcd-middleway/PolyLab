/** Compressed files kept in this browser (IndexedDB), so that they need no download. */

export interface StoredFile {
    name: string;
    size: number;
    /** Milliseconds since 1970. */
    date: number;
}

const FILES = 'files';
const CONTENTS = 'contents';

function connect(): Promise<IDBDatabase> {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open('polylab-compressed', 1);
        request.onupgradeneeded = () => {
            request.result.createObjectStore(FILES, { keyPath: 'name' });
            request.result.createObjectStore(CONTENTS);
        };
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
}

async function transact<T>(mode: IDBTransactionMode, action: (t: IDBTransaction) => IDBRequest<T> | void): Promise<T> {
    const db = await connect();
    try {
        return await new Promise<T>((resolve, reject) => {
            const t = db.transaction([FILES, CONTENTS], mode);
            const request = action(t);
            t.oncomplete = () => resolve(request?.result as T);
            t.onerror = t.onabort = () => reject(t.error ?? new Error('Storage failed'));
        });
    } finally {
        db.close();
    }
}

/** The most recent first. */
export async function listFiles(): Promise<StoredFile[]> {
    const files = await transact<StoredFile[]>('readonly', (t) => t.objectStore(FILES).getAll());
    return files.sort((a, b) => b.date - a.date);
}

/** Replaces a file of the same name. */
export function saveFile(name: string, bytes: Uint8Array): Promise<unknown> {
    return transact('readwrite', (t) => {
        t.objectStore(FILES).put({ name, size: bytes.length, date: Date.now() } satisfies StoredFile);
        t.objectStore(CONTENTS).put(new Blob([bytes as BlobPart]), name);
    });
}

export async function readFile(name: string): Promise<File> {
    const blob = await transact<Blob | undefined>('readonly', (t) => t.objectStore(CONTENTS).get(name));
    if (!blob) throw new Error(`${name} is no longer stored in this browser`);
    return new File([blob], name);
}

export function deleteFile(name: string): Promise<unknown> {
    return transact('readwrite', (t) => {
        t.objectStore(FILES).delete(name);
        t.objectStore(CONTENTS).delete(name);
    });
}
