export interface LruSandboxEntry<T = unknown> {
  key: string;
  subPath: string;
  value: T;
}

/**
 * Bounded LRU pool for L2 sandbox instances (1-2 on mobile/compact, 4-6 on desktop).
 * Preserves per-module subPath while evicting the least-recently-used hidden instances.
 */
export class SandboxLruPool<T = unknown> {
  private entries: Array<LruSandboxEntry<T>> = [];
  private maxSize: number;
  private onEvict?: (entry: LruSandboxEntry<T>) => void;

  constructor(maxSize: number, onEvict?: (entry: LruSandboxEntry<T>) => void) {
    this.maxSize = Math.max(1, maxSize);
    this.onEvict = onEvict;
  }

  setMaxSize(next: number): LruSandboxEntry<T>[] {
    this.maxSize = Math.max(1, next);
    return this.trim();
  }

  get(key: string): LruSandboxEntry<T> | undefined {
    const idx = this.entries.findIndex((e) => e.key === key);
    if (idx === -1) return undefined;
    const [item] = this.entries.splice(idx, 1);
    this.entries.push(item);
    return item;
  }

  peek(key: string): LruSandboxEntry<T> | undefined {
    return this.entries.find((e) => e.key === key);
  }

  values(): LruSandboxEntry<T>[] {
    return [...this.entries];
  }

  put(key: string, value: T, subPath = '/'): LruSandboxEntry<T>[] {
    const idx = this.entries.findIndex((e) => e.key === key);
    if (idx !== -1) {
      const [existing] = this.entries.splice(idx, 1);
      if (existing.value !== value) {
        this.onEvict?.(existing);
      }
      this.entries.push({ key, value, subPath });
      return [];
    }
    this.entries.push({ key, value, subPath });
    return this.trim();
  }

  delete(key: string): boolean {
    const idx = this.entries.findIndex((e) => e.key === key);
    if (idx === -1) return false;
    const [removed] = this.entries.splice(idx, 1);
    if (removed) {
      this.onEvict?.(removed);
    }
    return true;
  }

  retain(predicate: (entry: LruSandboxEntry<T>) => boolean): LruSandboxEntry<T>[] {
    const removed: LruSandboxEntry<T>[] = [];
    const kept: Array<LruSandboxEntry<T>> = [];
    for (const entry of this.entries) {
      if (predicate(entry)) {
        kept.push(entry);
      } else {
        removed.push(entry);
      }
    }
    this.entries = kept;
    for (const item of removed) {
      this.onEvict?.(item);
    }
    return removed;
  }

  updateSubPath(key: string, subPath: string): void {
    const found = this.entries.find((e) => e.key === key);
    if (found) found.subPath = subPath;
  }

  keys(): string[] {
    return this.entries.map((e) => e.key);
  }

  size(): number {
    return this.entries.length;
  }

  clear(): void {
    const evicted = this.entries.splice(0, this.entries.length);
    for (const item of evicted) this.onEvict?.(item);
  }

  private trim(): LruSandboxEntry<T>[] {
    const evicted: LruSandboxEntry<T>[] = [];
    while (this.entries.length > this.maxSize) {
      const oldest = this.entries.shift();
      if (oldest) {
        evicted.push(oldest);
        this.onEvict?.(oldest);
      }
    }
    return evicted;
  }
}
