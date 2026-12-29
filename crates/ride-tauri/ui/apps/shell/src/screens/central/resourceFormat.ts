import type {
  ClusterResourceSnapshot,
  ModuleResourceStats,
  NodeResourceSnapshot,
  ProcessResourceStats,
} from '../../state/hostTypes';

export type NodeScopeFilter = 'local' | 'central';

export interface NodeResourceTotals {
  wasmMemoryBytes: number;
  wasmMemoryPeakBytes: number;
  cpuTimeUs: number;
  pollCount: number;
  maxPollUs: number;
  busBytes: number;
  busMsgs: number;
  activeSubscriptions: number;
  activeDeliveries: number;
  httpRequests: number;
  sqliteOpenConns: number;
  sqliteQueries: number;
  processActive: number;
  processSpawns: number;
  sandboxDiskBytes: number;
  codeDiskBytes: number;
  diskBytes: number;
}

export interface ModuleNodeSample {
  memoryBytes: number;
  cpuPercent: number;
  busBytesPerSec: number;
}

export interface ModuleSampleSlice {
  central: ModuleNodeSample | null;
  local: ModuleNodeSample | null;
}

export interface ProcessSample {
  memoryBytes: number;
  hostMemoryBytes: number;
  shellMemoryBytes: number;
  wasmMemoryBytes: number;
  cpuPercent: number;
  hostCpuPercent: number;
  shellCpuPercent: number;
  wasmCpuPercent: number;
}

export interface ResourceSamplePoint {
  capturedAtMs: number;
  byModule: Record<string, ModuleSampleSlice>;
  process: {
    central: ProcessSample | null;
    local: ProcessSample | null;
  };
}

export interface ModuleColorToken {
  fill: string;
  stroke: string;
  dotClass: string;
}

export const TOTAL_LAYER_COLORS: Record<'wasm' | 'host' | 'shell', ModuleColorToken> = {
  wasm: { fill: '#0ea5e9', stroke: '#0284c7', dotClass: 'bg-sky-500' },
  host: { fill: '#6366f1', stroke: '#4f46e5', dotClass: 'bg-indigo-500' },
  shell: { fill: '#f59e0b', stroke: '#d97706', dotClass: 'bg-amber-500' },
};

export const MODULE_LAYER_PALETTE: readonly ModuleColorToken[] = [
  { fill: '#0ea5e9', stroke: '#0284c7', dotClass: 'bg-sky-500' },
  { fill: '#10b981', stroke: '#059669', dotClass: 'bg-emerald-500' },
  { fill: '#8b5cf6', stroke: '#7c3aed', dotClass: 'bg-violet-500' },
  { fill: '#f59e0b', stroke: '#d97706', dotClass: 'bg-amber-500' },
  { fill: '#f43f5e', stroke: '#e11d48', dotClass: 'bg-rose-500' },
  { fill: '#06b6d4', stroke: '#0891b2', dotClass: 'bg-cyan-500' },
  { fill: '#6366f1', stroke: '#4f46e5', dotClass: 'bg-indigo-500' },
  { fill: '#ec4899', stroke: '#db2777', dotClass: 'bg-pink-500' },
  { fill: '#14b8a6', stroke: '#0d9488', dotClass: 'bg-teal-500' },
  { fill: '#f97316', stroke: '#ea580c', dotClass: 'bg-orange-500' },
];

export function moduleLayerColor(index: number): ModuleColorToken {
  return MODULE_LAYER_PALETTE[index % MODULE_LAYER_PALETTE.length];
}

export function shortModuleName(id: string): string {
  const clean = id.trim();
  const slash = clean.lastIndexOf('/');
  return slash >= 0 && slash + 1 < clean.length ? clean.slice(slash + 1) : clean;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let val = bytes / 1024;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  const digits = val >= 100 ? 0 : val >= 10 ? 1 : 2;
  return `${val.toFixed(digits)} ${units[idx]}`;
}

export function formatBytesRate(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return '0 B/s';
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatCpuPercent(pct: number): string {
  if (!Number.isFinite(pct) || pct <= 0) return '0.0%';
  if (pct >= 100) return `${pct.toFixed(0)}%`;
  return `${pct.toFixed(1)}%`;
}

export function formatDurationUs(us: number): string {
  if (!Number.isFinite(us) || us <= 0) return '0 ms';
  if (us < 1_000) return `${Math.round(us)} µs`;
  const ms = us / 1_000;
  if (ms < 1_000) {
    return `${ms >= 100 ? ms.toFixed(0) : ms.toFixed(1)} ms`;
  }
  const sec = ms / 1_000;
  if (sec < 60) {
    return `${sec.toFixed(2)} s`;
  }
  const min = Math.floor(sec / 60);
  const rem = Math.round(sec % 60);
  return `${min}m ${rem}s`;
}

export function summarizeNodeStats(
  node?: NodeResourceSnapshot | null,
): NodeResourceTotals {
  const modules = node?.modules ?? [];
  const totals: NodeResourceTotals = {
    wasmMemoryBytes: 0,
    wasmMemoryPeakBytes: 0,
    cpuTimeUs: 0,
    pollCount: 0,
    maxPollUs: 0,
    busBytes: 0,
    busMsgs: 0,
    activeSubscriptions: 0,
    activeDeliveries: 0,
    httpRequests: 0,
    sqliteOpenConns: 0,
    sqliteQueries: 0,
    processActive: 0,
    processSpawns: 0,
    sandboxDiskBytes: 0,
    codeDiskBytes: 0,
    diskBytes: 0,
  };
  for (const m of modules) {
    totals.wasmMemoryBytes += m.wasm_memory_bytes;
    totals.wasmMemoryPeakBytes += m.wasm_memory_peak_bytes;
    totals.cpuTimeUs += m.cpu_time_us;
    totals.pollCount += m.poll_count;
    totals.maxPollUs = Math.max(totals.maxPollUs, m.max_poll_us);
    totals.busBytes += m.bus_rx_bytes + m.bus_tx_bytes;
    totals.busMsgs += m.bus_rx_msgs + m.bus_tx_msgs;
    totals.activeSubscriptions += m.active_subscriptions;
    totals.activeDeliveries += m.active_deliveries;
    totals.httpRequests += m.http_in_requests + m.http_out_requests;
    totals.sqliteOpenConns += m.sqlite_open_conns;
    totals.sqliteQueries += m.sqlite_queries;
    totals.processActive += m.process_active;
    totals.processSpawns += m.process_spawns;
    totals.sandboxDiskBytes += m.sandbox_disk_bytes;
    totals.codeDiskBytes += m.code_disk_bytes;
    totals.diskBytes += m.sandbox_disk_bytes + m.code_disk_bytes;
  }
  return totals;
}

export function sortNodeModules(
  node?: NodeResourceSnapshot | null,
): ModuleResourceStats[] {
  return [...(node?.modules ?? [])].sort(
    (a, b) =>
      b.wasm_memory_bytes - a.wasm_memory_bytes ||
      b.cpu_time_us - a.cpu_time_us ||
      a.id.localeCompare(b.id),
  );
}

function computeNodeSample(
  prev: ModuleResourceStats | null,
  next: ModuleResourceStats | null,
  dtMs: number,
  dtSec: number,
): ModuleNodeSample | null {
  if (!next) return null;
  if (!prev) {
    return {
      memoryBytes: next.wasm_memory_bytes,
      cpuPercent: 0,
      busBytesPerSec: 0,
    };
  }
  const deltaCpuUs = Math.max(0, next.cpu_time_us - prev.cpu_time_us);
  const nextBus = next.bus_rx_bytes + next.bus_tx_bytes;
  const prevBus = prev.bus_rx_bytes + prev.bus_tx_bytes;
  const deltaBus = Math.max(0, nextBus - prevBus);
  return {
    memoryBytes: next.wasm_memory_bytes,
    cpuPercent: (deltaCpuUs / 1_000 / dtMs) * 100,
    busBytesPerSec: deltaBus / dtSec,
  };
}

function computeProcessSample(
  prevProc: ProcessResourceStats | null | undefined,
  nextProc: ProcessResourceStats | null | undefined,
  pidWasmMemBytes: number,
  pidWasmCpuPct: number,
  dtMs: number,
): ProcessSample | null {
  if (!nextProc) return null;
  const wasmMemoryBytes = Math.min(pidWasmMemBytes, nextProc.memory_bytes);
  const hostMemoryBytes = Math.max(0, nextProc.memory_bytes - wasmMemoryBytes);
  const shellMemoryBytes = Math.max(0, nextProc.shell_memory_bytes);
  const memoryBytes = nextProc.memory_bytes + shellMemoryBytes;

  if (!prevProc || prevProc.pid !== nextProc.pid) {
    return {
      memoryBytes,
      hostMemoryBytes,
      shellMemoryBytes,
      wasmMemoryBytes,
      cpuPercent: 0,
      hostCpuPercent: 0,
      shellCpuPercent: 0,
      wasmCpuPercent: 0,
    };
  }

  const deltaHostCpuUs = Math.max(0, nextProc.cpu_time_us - prevProc.cpu_time_us);
  const deltaShellCpuUs = Math.max(0, nextProc.shell_cpu_time_us - prevProc.shell_cpu_time_us);
  const procTotalCpuPct = (deltaHostCpuUs / 1_000 / dtMs) * 100;
  const shellCpuPercent = (deltaShellCpuUs / 1_000 / dtMs) * 100;
  const wasmCpuPercent = Math.min(pidWasmCpuPct, procTotalCpuPct);
  const hostCpuPercent = Math.max(0, procTotalCpuPct - wasmCpuPercent);
  return {
    memoryBytes,
    hostMemoryBytes,
    shellMemoryBytes,
    wasmMemoryBytes,
    cpuPercent: procTotalCpuPct + shellCpuPercent,
    hostCpuPercent,
    shellCpuPercent,
    wasmCpuPercent,
  };
}

export function buildResourceSamplePoint(
  prev: ClusterResourceSnapshot | null,
  next: ClusterResourceSnapshot,
): ResourceSamplePoint {
  const dtMs = prev ? Math.max(next.captured_at_ms - prev.captured_at_ms, 100) : 500;
  const dtSec = dtMs / 1_000;
  const prevCentral = new Map((prev?.central?.modules ?? []).map((m) => [m.id, m]));
  const prevLocal = new Map((prev?.local.modules ?? []).map((m) => [m.id, m]));
  const nextCentral = new Map((next.central?.modules ?? []).map((m) => [m.id, m]));
  const nextLocal = new Map(next.local.modules.map((m) => [m.id, m]));

  const ids = new Set<string>([...nextCentral.keys(), ...nextLocal.keys()]);
  const byModule: Record<string, ModuleSampleSlice> = {};
  let localWasmMem = 0;
  let centralWasmMem = 0;
  let localWasmCpu = 0;
  let centralWasmCpu = 0;
  for (const id of ids) {
    const central = computeNodeSample(
      prevCentral.get(id) ?? null,
      nextCentral.get(id) ?? null,
      dtMs,
      dtSec,
    );
    const local = computeNodeSample(
      prevLocal.get(id) ?? null,
      nextLocal.get(id) ?? null,
      dtMs,
      dtSec,
    );
    byModule[id] = { central, local };
    if (central) {
      centralWasmMem += central.memoryBytes;
      centralWasmCpu += central.cpuPercent;
    }
    if (local) {
      localWasmMem += local.memoryBytes;
      localWasmCpu += local.cpuPercent;
    }
  }

  const samePid = Boolean(
    next.central?.process &&
      next.local.process &&
      next.central.process.pid > 0 &&
      next.central.process.pid === next.local.process.pid,
  );
  const localPidWasmMem = samePid ? localWasmMem + centralWasmMem : localWasmMem;
  const localPidWasmCpu = samePid ? localWasmCpu + centralWasmCpu : localWasmCpu;
  const centralPidWasmMem = samePid ? localWasmMem + centralWasmMem : centralWasmMem;
  const centralPidWasmCpu = samePid ? localWasmCpu + centralWasmCpu : centralWasmCpu;

  return {
    capturedAtMs: next.captured_at_ms,
    byModule,
    process: {
      central: computeProcessSample(
        prev?.central?.process,
        next.central?.process,
        centralPidWasmMem,
        centralPidWasmCpu,
        dtMs,
      ),
      local: computeProcessSample(
        prev?.local.process,
        next.local.process,
        localPidWasmMem,
        localPidWasmCpu,
        dtMs,
      ),
    },
  };
}

export function readSliceMetric(
  slice: ModuleSampleSlice | undefined,
  scope: NodeScopeFilter,
  metric: keyof ModuleNodeSample,
): number {
  if (!slice) return 0;
  const node = scope === 'central' ? slice.central : slice.local;
  return node ? node[metric] : 0;
}
