/**
 * Origin-scoped IndexedDB cache for downloaded open-source VRM samples and
 * user-dropped `.vrm` / `.vrma` files (keeps git & OCI layers lightweight).
 */

const DB_NAME = 'ride-avatar-models-v1';
const STORE_NAME = 'files';

export interface CachedModelRecord {
  id: string;
  name: string;
  kind: 'vrm' | 'vrma';
  bytes: ArrayBuffer;
  updatedAt: number;
}

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === 'undefined') {
      reject(new Error('IndexedDB unavailable'));
      return;
    }
    const req = indexedDB.open(DB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME, { keyPath: 'id' });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('Failed to open model cache DB'));
  });
}

export async function putCachedModel(record: CachedModelRecord): Promise<void> {
  const db = await openDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    tx.objectStore(STORE_NAME).put(record);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('Failed to write cached model'));
  });
  db.close();
}

export async function getCachedModel(id: string): Promise<CachedModelRecord | null> {
  try {
    const db = await openDb();
    const result = await new Promise<CachedModelRecord | null>((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const req = tx.objectStore(STORE_NAME).get(id);
      req.onsuccess = () => resolve((req.result as CachedModelRecord | undefined) ?? null);
      req.onerror = () => reject(req.error ?? new Error('Failed to read cached model'));
    });
    db.close();
    return result;
  } catch {
    return null;
  }
}

export async function listCachedModels(): Promise<Array<Omit<CachedModelRecord, 'bytes'> & { sizeBytes: number }>> {
  try {
    const db = await openDb();
    const rows = await new Promise<CachedModelRecord[]>((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const req = tx.objectStore(STORE_NAME).getAll();
      req.onsuccess = () => resolve((req.result as CachedModelRecord[]) ?? []);
      req.onerror = () => reject(req.error ?? new Error('Failed to list cached models'));
    });
    db.close();
    return rows.map((r) => ({
      id: r.id,
      name: r.name,
      kind: r.kind,
      updatedAt: r.updatedAt,
      sizeBytes: r.bytes.byteLength,
    }));
  } catch {
    return [];
  }
}

export async function deleteCachedModel(id: string): Promise<void> {
  try {
    const db = await openDb();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readwrite');
      tx.objectStore(STORE_NAME).delete(id);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error ?? new Error('Failed to delete cached model'));
    });
    db.close();
  } catch {
    // ignore cleanup failures
  }
}
