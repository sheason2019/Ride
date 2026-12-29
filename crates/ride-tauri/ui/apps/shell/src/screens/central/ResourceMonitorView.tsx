import { useMemo, useState } from 'react';
import {
  Activity,
  ArrowLeft,
  Cpu,
  HardDrive,
  Laptop,
  Layers,
  MemoryStick,
  Server,
} from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  DRILL_SLIDE_VARIANTS,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  IconButton,
  ProgressRing,
  Switch,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import type { HostBridge } from '../../state/hostBridge';
import type { CentralEntry, CentralStatusMap } from '../../state/hostTypes';
import { useResourceStats } from '../../state/useResourceStats';
import { CentralStatusDot, type StatusDotTone } from './CentralStatusStrip';
import {
  DashboardPanel,
  DiskCompositionChart,
  StackedAreaChart,
  type AreaChartSeries,
} from './ResourceCharts';
import {
  TOTAL_LAYER_COLORS,
  formatBytes,
  formatBytesRate,
  formatCpuPercent,
  formatDurationUs,
  moduleLayerColor,
  readSliceMetric,
  shortModuleName,
  sortNodeModules,
  summarizeNodeStats,
  type ModuleColorToken,
  type NodeScopeFilter,
} from './resourceFormat';

export interface ResourceMonitorViewProps {
  bridge: HostBridge;
  drillDirection: number;
  centrals: CentralEntry[];
  centralStatuses: CentralStatusMap;
  activeRemoteUrl: string;
  onBack: () => void;
}

type TotalLayerId = 'wasm' | 'host' | 'shell';

function formatEndpoint(rawUrl: string): string {
  if (!rawUrl) return '127.0.0.1';
  return rawUrl.replace(/^https?:\/\//i, '').replace(/\/+$/, '');
}

export function ResourceMonitorView({
  bridge,
  drillDirection,
  centrals,
  centralStatuses,
  activeRemoteUrl,
  onBack,
}: ResourceMonitorViewProps) {
  const { t } = useTranslation();
  const [selectedMachineUrl, setSelectedMachineUrl] = useState<string>('');
  const [localRole, setLocalRole] = useState<NodeScopeFilter>('local');
  const [splitByModule, setSplitByModule] = useState(false);
  const [hoveredTotalLayer, setHoveredTotalLayer] = useState<string | null>(null);
  const [hoveredModuleId, setHoveredModuleId] = useState<string | null>(null);

  const machineItems = useMemo(() => {
    const seen = new Set<string>();
    const list: Array<{
      key: string;
      url: string;
      name: string;
      isLocal: boolean;
      dotTone: StatusDotTone;
    }> = [
      {
        key: '__local__',
        url: '',
        name: t('centralLocal'),
        isLocal: true,
        dotTone: 'green',
      },
    ];
    const pushRemote = (rawUrl: string) => {
      const clean = rawUrl.trim();
      if (!clean || seen.has(clean)) return;
      seen.add(clean);
      const isCurrent = activeRemoteUrl === clean;
      const presence = centralStatuses[clean];
      const dotTone: StatusDotTone = isCurrent
        ? 'green'
        : presence === 'online'
          ? 'green'
          : presence === 'auth_required'
            ? 'amber'
            : presence === 'checking'
              ? 'amber-pulse'
              : 'slate';
      list.push({
        key: clean,
        url: clean,
        name: formatEndpoint(clean),
        isLocal: false,
        dotTone,
      });
    };
    if (activeRemoteUrl) {
      pushRemote(activeRemoteUrl);
    }
    for (const entry of centrals) {
      pushRemote(entry.url);
    }
    return list;
  }, [centrals, centralStatuses, activeRemoteUrl, t]);

  const effectiveTargetUrl = useMemo(() => {
    if (!selectedMachineUrl) return null;
    const stillExists = machineItems.some((item) => item.url === selectedMachineUrl);
    return stillExists ? selectedMachineUrl : null;
  }, [selectedMachineUrl, machineItems]);

  const stream = useResourceStats({
    bridge,
    enabled: true,
    targetUrl: effectiveTargetUrl,
  });

  const snapshot = stream.snapshot;
  const isRemote = effectiveTargetUrl !== null;
  const effectiveScope: NodeScopeFilter = isRemote ? 'central' : localRole;

  const activeNode =
    effectiveScope === 'central' ? (snapshot?.central ?? null) : (snapshot?.local ?? null);
  const activeProcess = activeNode?.process ?? null;

  const scopedModules = useMemo(() => sortNodeModules(activeNode), [activeNode]);
  const scopedModuleIds = useMemo(() => scopedModules.map((mod) => mod.id), [scopedModules]);

  // Stable jewel color per module across both Peer and Central so colors never jump on toggle.
  const colorByModule = useMemo(() => {
    const ids = new Set<string>();
    for (const mod of snapshot?.local.modules ?? []) ids.add(mod.id);
    for (const mod of snapshot?.central?.modules ?? []) ids.add(mod.id);
    const map = new Map<string, ModuleColorToken>();
    [...ids]
      .sort((a, b) => a.localeCompare(b))
      .forEach((id, idx) => {
        map.set(id, moduleLayerColor(idx));
      });
    return map;
  }, [snapshot]);

  const displayedTotals = useMemo(() => summarizeNodeStats(activeNode), [activeNode]);

  const latestPoint =
    stream.history.length > 0 ? stream.history[stream.history.length - 1] : null;
  const latestProcess = latestPoint
    ? effectiveScope === 'central'
      ? latestPoint.process.central
      : latestPoint.process.local
    : null;

  const hasShell = useMemo(() => {
    if (
      activeProcess &&
      (activeProcess.shell_process_count > 0 || activeProcess.shell_memory_bytes > 0)
    ) {
      return true;
    }
    return stream.history.some((pt) => {
      const p = effectiveScope === 'central' ? pt.process.central : pt.process.local;
      return Boolean(p && p.shellMemoryBytes > 0);
    });
  }, [activeProcess, stream.history, effectiveScope]);

  const totalMemorySeries = useMemo<AreaChartSeries[]>(() => {
    const readProc = (idx: number) => {
      const pt = stream.history[idx];
      return effectiveScope === 'central' ? pt.process.central : pt.process.local;
    };
    const n = stream.history.length;
    const wasmVals: number[] = new Array(n);
    const hostVals: number[] = new Array(n);
    const shellVals: number[] = new Array(n);
    for (let i = 0; i < n; i += 1) {
      const p = readProc(i);
      wasmVals[i] = p?.wasmMemoryBytes ?? 0;
      hostVals[i] = p?.hostMemoryBytes ?? 0;
      shellVals[i] = p?.shellMemoryBytes ?? 0;
    }
    const list: AreaChartSeries[] = [
      { id: 'wasm', color: TOTAL_LAYER_COLORS.wasm, values: wasmVals },
      { id: 'host', color: TOTAL_LAYER_COLORS.host, values: hostVals },
    ];
    if (hasShell) {
      list.push({ id: 'shell', color: TOTAL_LAYER_COLORS.shell, values: shellVals });
    }
    return list;
  }, [stream.history, effectiveScope, hasShell]);

  const totalCpuSeries = useMemo<AreaChartSeries[]>(() => {
    const n = stream.history.length;
    const wasmVals: number[] = new Array(n);
    const hostVals: number[] = new Array(n);
    const shellVals: number[] = new Array(n);
    for (let i = 0; i < n; i += 1) {
      const pt = stream.history[i];
      const p = effectiveScope === 'central' ? pt.process.central : pt.process.local;
      wasmVals[i] = p?.wasmCpuPercent ?? 0;
      hostVals[i] = p?.hostCpuPercent ?? 0;
      shellVals[i] = p?.shellCpuPercent ?? 0;
    }
    const list: AreaChartSeries[] = [
      { id: 'wasm', color: TOTAL_LAYER_COLORS.wasm, values: wasmVals },
      { id: 'host', color: TOTAL_LAYER_COLORS.host, values: hostVals },
    ];
    if (hasShell) {
      list.push({ id: 'shell', color: TOTAL_LAYER_COLORS.shell, values: shellVals });
    }
    return list;
  }, [stream.history, effectiveScope, hasShell]);

  const moduleSeries = useMemo(() => {
    const build = (metric: 'memoryBytes' | 'cpuPercent' | 'busBytesPerSec'): AreaChartSeries[] =>
      scopedModuleIds.map((id, idx) => ({
        id,
        color: colorByModule.get(id) ?? moduleLayerColor(idx),
        values: stream.history.map((pt) =>
          readSliceMetric(pt.byModule[id], effectiveScope, metric),
        ),
      }));
    return {
      memory: build('memoryBytes'),
      cpu: build('cpuPercent'),
      bus: build('busBytesPerSec'),
    };
  }, [stream.history, scopedModuleIds, colorByModule, effectiveScope]);

  const latestAggregateRates = useMemo(() => {
    if (!latestPoint) return { cpuPercent: 0, busBytesPerSec: 0 };
    let cpuPercent = 0;
    let busBytesPerSec = 0;
    for (const id of scopedModuleIds) {
      const slice = latestPoint.byModule[id];
      cpuPercent += readSliceMetric(slice, effectiveScope, 'cpuPercent');
      busBytesPerSec += readSliceMetric(slice, effectiveScope, 'busBytesPerSec');
    }
    return { cpuPercent, busBytesPerSec };
  }, [latestPoint, scopedModuleIds, effectiveScope]);

  const moduleDiskSegments = useMemo(() => {
    return scopedModules
      .map((mod, idx) => ({
        id: mod.id,
        bytes: mod.sandbox_disk_bytes + mod.code_disk_bytes,
        color: colorByModule.get(mod.id) ?? moduleLayerColor(idx),
      }))
      .sort((a, b) => b.bytes - a.bytes || a.id.localeCompare(b.id));
  }, [scopedModules, colorByModule]);

  const totalLayerLabels: Record<TotalLayerId, string> = useMemo(
    () => ({
      shell: t('resourceShellLayer'),
      host: t('resourceHostLayer'),
      wasm: t('resourceModuleLayer'),
    }),
    [t],
  );

  const hoveredTotalInfo = useMemo(() => {
    if (!hoveredTotalLayer || !latestProcess) return null;
    if (
      hoveredTotalLayer !== 'shell' &&
      hoveredTotalLayer !== 'host' &&
      hoveredTotalLayer !== 'wasm'
    ) {
      return null;
    }
    const key: TotalLayerId = hoveredTotalLayer;
    const color = TOTAL_LAYER_COLORS[key];
    const name = totalLayerLabels[key];
    const mem =
      key === 'shell'
        ? latestProcess.shellMemoryBytes
        : key === 'host'
          ? latestProcess.hostMemoryBytes
          : latestProcess.wasmMemoryBytes;
    const cpu =
      key === 'shell'
        ? latestProcess.shellCpuPercent
        : key === 'host'
          ? latestProcess.hostCpuPercent
          : latestProcess.wasmCpuPercent;
    return {
      memory: { name, value: formatBytes(mem), dotClass: color.dotClass },
      cpu: { name, value: formatCpuPercent(cpu), dotClass: color.dotClass },
    };
  }, [hoveredTotalLayer, latestProcess, totalLayerLabels]);

  const hoveredModuleInfo = useMemo(() => {
    if (!hoveredModuleId || !latestPoint) return null;
    const color = colorByModule.get(hoveredModuleId);
    if (!color) return null;
    const slice = latestPoint.byModule[hoveredModuleId];
    const mod = scopedModules.find((item) => item.id === hoveredModuleId);
    const name = shortModuleName(hoveredModuleId);
    return {
      memory: {
        name,
        value: formatBytes(readSliceMetric(slice, effectiveScope, 'memoryBytes')),
        dotClass: color.dotClass,
      },
      cpu: {
        name,
        value: formatCpuPercent(readSliceMetric(slice, effectiveScope, 'cpuPercent')),
        dotClass: color.dotClass,
      },
      bus: {
        name,
        value: formatBytesRate(readSliceMetric(slice, effectiveScope, 'busBytesPerSec')),
        dotClass: color.dotClass,
      },
      disk: {
        name,
        value: formatBytes(mod ? mod.sandbox_disk_bytes + mod.code_disk_bytes : 0),
        dotClass: color.dotClass,
      },
    };
  }, [hoveredModuleId, latestPoint, colorByModule, scopedModules, effectiveScope]);

  const showLocalRoleToggle =
    !isRemote &&
    Boolean(
      snapshot?.central &&
        (snapshot.central.modules.length > 0 || snapshot.central.process != null),
    );
  const visibleError =
    stream.error ?? (effectiveScope === 'central' ? (snapshot?.central_error ?? null) : null);

  const selectedMachineLabel =
    machineItems.find((item) => item.url === (effectiveTargetUrl ?? ''))?.name ??
    t('centralLocal');

  const totalLegendKeys: TotalLayerId[] = hasShell ? ['shell', 'host', 'wasm'] : ['host', 'wasm'];

  return (
    <m.section
      key="resources"
      data-testid="resource-monitor-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto flex w-full max-w-[860px] flex-1 flex-col gap-5 px-5 pt-10 pb-20 sm:px-8 sm:pt-12"
    >
      <header
        data-testid="resource-monitor-header"
        className="flex min-w-0 items-center gap-3 px-1"
      >
        <Tooltip>
          <TooltipTrigger
            render={
              <IconButton
                variant="tonal"
                size="default"
                label={t('backLabel')}
                title=""
                data-testid="resource-monitor-back-btn"
                onClick={onBack}
              >
                <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
              </IconButton>
            }
          />
          <TooltipContent side="top">{t('backLabel')}</TooltipContent>
        </Tooltip>
        <div className="min-w-0">
          <h1 className="m-0 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground sm:text-[24px]">
            {t('resourceMonitorTitle')}
          </h1>
        </div>
      </header>

      <GlassSection
        variant="card"
        aria-label={selectedMachineLabel}
        data-testid="resource-total-card"
      >
        <GlassSectionHeader
          title={selectedMachineLabel}
          actions={
            <div className="flex flex-wrap items-center gap-3">
              {machineItems.length > 1 && (
                <div
                  role="tablist"
                  aria-label={t('resourceMachineSelector')}
                  data-testid="resource-machine-selector"
                  className="flex flex-wrap items-center gap-1 rounded-xl bg-glass-inset p-1"
                >
                  {machineItems.map((machine) => {
                    const active = (effectiveTargetUrl ?? '') === machine.url;
                    return (
                      <button
                        key={machine.key}
                        type="button"
                        role="tab"
                        aria-selected={active}
                        data-testid={`resource-machine-tab-${machine.key}`}
                        onClick={() => {
                          setSelectedMachineUrl(machine.url);
                          setLocalRole('local');
                          setHoveredTotalLayer(null);
                          setHoveredModuleId(null);
                        }}
                        className={cn(
                          'inline-flex max-w-[180px] items-center gap-1.5 rounded-lg px-2.5 py-1 text-[12px] font-medium transition-colors cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring',
                          active
                            ? 'bg-background/85 text-foreground shadow-xs'
                            : 'text-muted-foreground hover:text-foreground',
                        )}
                      >
                        {machine.isLocal ? (
                          <Laptop size={12} aria-hidden="true" className="shrink-0" />
                        ) : (
                          <Server size={12} aria-hidden="true" className="shrink-0" />
                        )}
                        <span className="truncate font-mono text-[11.5px]">
                          {machine.name}
                        </span>
                        <CentralStatusDot tone={machine.dotTone} />
                      </button>
                    );
                  })}
                </div>
              )}

              {showLocalRoleToggle && (
                <div
                  role="tablist"
                  aria-label={t('resourceNodeScope')}
                  className="inline-flex items-center rounded-lg bg-glass-inset p-0.5 text-[11.5px]"
                >
                  {(
                    [
                      ['local', t('resourcePeerRole')],
                      ['central', t('resourceCentralRole')],
                    ] as const
                  ).map(([key, label]) => (
                    <button
                      key={key}
                      type="button"
                      role="tab"
                      aria-selected={effectiveScope === key}
                      data-testid={`resource-filter-${key}`}
                      onClick={() => {
                        setLocalRole(key);
                        setHoveredTotalLayer(null);
                        setHoveredModuleId(null);
                      }}
                      className={cn(
                        'rounded-md px-2 py-0.5 font-medium transition-colors cursor-pointer outline-none',
                        effectiveScope === key
                          ? 'bg-background/85 text-foreground shadow-xs'
                          : 'text-muted-foreground hover:text-foreground',
                      )}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              )}
            </div>
          }
        />

        {visibleError && (
          <div
            data-testid="resource-stream-error"
            className="glass-mosaic-rose px-4 py-2.5 text-xs text-destructive"
          >
            {stream.error
              ? stream.error
              : t('resourceRemoteUnavailable', { error: visibleError })}
          </div>
        )}

        {!snapshot ? (
          <GlassSectionEmpty>
            <div className="inline-flex items-center gap-2">
              {stream.connecting && <ProgressRing size={14} className="text-primary" />}
              <span>{stream.error ?? t('resourceConnecting')}</span>
            </div>
          </GlassSectionEmpty>
        ) : !activeProcess || !latestProcess ? (
          <GlassSectionEmpty>{t('resourceProcessUnavailable')}</GlassSectionEmpty>
        ) : (
          <div className="flex flex-col gap-3 p-4">
            <div
              data-testid="resource-total-grid"
              className="grid grid-cols-1 gap-3.5 sm:grid-cols-2"
            >
              <DashboardPanel
                testId="resource-total-memory"
                icon={<MemoryStick size={13} aria-hidden="true" />}
                label={t('resourceTotalMemory')}
                value={formatBytes(latestProcess.memoryBytes)}
                sublabel={formatCjkSpacing(
                  hasShell
                    ? `${t('resourceShellLayer')} ${formatBytes(latestProcess.shellMemoryBytes)} · ${t('resourceHostLayer')} ${formatBytes(latestProcess.hostMemoryBytes)} · ${t('resourceModuleLayer')} ${formatBytes(latestProcess.wasmMemoryBytes)}`
                    : `${t('resourceHostLayer')} ${formatBytes(latestProcess.hostMemoryBytes)} · ${t('resourceModuleLayer')} ${formatBytes(latestProcess.wasmMemoryBytes)} · ${t('resourcePeak')} ${formatBytes(activeProcess.memory_peak_bytes)}`,
                )}
                hoveredBadge={hoveredTotalInfo?.memory}
                chart={
                  <StackedAreaChart
                    testId="resource-total-chart-memory"
                    sampleCount={stream.history.length}
                    series={totalMemorySeries}
                    stacked
                    hoveredId={hoveredTotalLayer}
                    onHover={setHoveredTotalLayer}
                    singleStrokeClass="stroke-indigo-500 dark:stroke-indigo-400"
                    singleFillColor="#6366f1"
                    minMaxFloor={1024 * 1024}
                    formatScale={formatBytes}
                  />
                }
              />

              <DashboardPanel
                testId="resource-total-cpu"
                icon={<Cpu size={13} aria-hidden="true" />}
                label={t('resourceTotalCpu')}
                value={formatCpuPercent(latestProcess.cpuPercent)}
                sublabel={formatCjkSpacing(
                  hasShell
                    ? `${t('resourceShellLayer')} ${formatCpuPercent(latestProcess.shellCpuPercent)} · ${t('resourceHostLayer')} ${formatCpuPercent(latestProcess.hostCpuPercent)} · ${t('resourceModuleLayer')} ${formatCpuPercent(latestProcess.wasmCpuPercent)}`
                    : `${t('resourceHostLayer')} ${formatCpuPercent(latestProcess.hostCpuPercent)} · ${t('resourceModuleLayer')} ${formatCpuPercent(latestProcess.wasmCpuPercent)} · ${t('resourceCumulative', { value: formatDurationUs(activeProcess.cpu_time_us) })}`,
                )}
                hoveredBadge={hoveredTotalInfo?.cpu}
                chart={
                  <StackedAreaChart
                    testId="resource-total-chart-cpu"
                    sampleCount={stream.history.length}
                    series={totalCpuSeries}
                    stacked
                    hoveredId={hoveredTotalLayer}
                    onHover={setHoveredTotalLayer}
                    singleStrokeClass="stroke-emerald-500 dark:stroke-emerald-400"
                    singleFillColor="#10b981"
                    minMaxFloor={5}
                    formatScale={formatCpuPercent}
                  />
                }
              />
            </div>

            <div
              data-testid="resource-total-legend"
              className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5 px-1 pt-0.5"
            >
              <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
                {totalLegendKeys.map((key) => {
                  const color = TOTAL_LAYER_COLORS[key];
                  const active = hoveredTotalLayer === key;
                  const dimmed = hoveredTotalLayer !== null && !active;
                  const suffix =
                    key === 'shell' && activeProcess.shell_process_count > 1
                      ? ` (${activeProcess.shell_process_count})`
                      : '';
                  return (
                    <span
                      key={key}
                      onMouseEnter={() => setHoveredTotalLayer(key)}
                      onMouseLeave={() => setHoveredTotalLayer(null)}
                      className={cn(
                        'inline-flex cursor-pointer items-center gap-1.5 font-mono text-[11px] transition-opacity',
                        active ? 'text-foreground font-medium' : 'text-muted-foreground',
                        dimmed && 'opacity-45',
                      )}
                    >
                      <span
                        aria-hidden="true"
                        className={cn('size-2 shrink-0 rounded-full', color.dotClass)}
                      />
                      <span>
                        {totalLayerLabels[key]}
                        {suffix}
                      </span>
                    </span>
                  );
                })}
              </div>

              <span className="font-mono text-[11px] text-muted-foreground/80 tabular-nums">
                {formatCjkSpacing(
                  activeProcess.thread_count > 0
                    ? `PID ${activeProcess.pid} · ${t('resourceThreads', { count: activeProcess.thread_count })}`
                    : `PID ${activeProcess.pid}`,
                )}
              </span>
            </div>
          </div>
        )}
      </GlassSection>

      {snapshot && (
        <GlassSection
          variant="card"
          aria-label={t('resourceModuleSectionTitle')}
          data-testid="resource-modules-card"
        >
          <GlassSectionHeader
            title={t('resourceModuleSectionTitle')}
            actions={
              <label className="inline-flex items-center gap-2 text-xs text-muted-foreground select-none cursor-pointer">
                <Layers size={13} aria-hidden="true" />
                <span>{t('resourceLayerByModule')}</span>
                <Switch
                  aria-label={t('resourceLayerByModule')}
                  data-testid="resource-layer-switch"
                  checked={splitByModule}
                  onCheckedChange={setSplitByModule}
                />
              </label>
            }
          />

          {scopedModuleIds.length === 0 ? (
            <GlassSectionEmpty>{t('resourceEmpty')}</GlassSectionEmpty>
          ) : (
            <div className="flex flex-col gap-3 p-4">
              <div
                data-testid="resource-kpi-grid"
                className="grid grid-cols-1 gap-3.5 sm:grid-cols-2"
              >
                <DashboardPanel
                  testId="resource-kpi-memory"
                  icon={<MemoryStick size={13} aria-hidden="true" />}
                  label={t('resourceMemory')}
                  value={formatBytes(displayedTotals.wasmMemoryBytes)}
                  sublabel={formatCjkSpacing(
                    `${t('resourcePeak')} ${formatBytes(displayedTotals.wasmMemoryPeakBytes)}`,
                  )}
                  hoveredBadge={splitByModule ? hoveredModuleInfo?.memory : null}
                  chart={
                    <StackedAreaChart
                      testId="resource-chart-memory"
                      sampleCount={stream.history.length}
                      series={moduleSeries.memory}
                      stacked={splitByModule}
                      hoveredId={hoveredModuleId}
                      onHover={setHoveredModuleId}
                      singleStrokeClass="stroke-sky-500 dark:stroke-sky-400"
                      singleFillColor="#0ea5e9"
                      minMaxFloor={1024 * 64}
                      formatScale={formatBytes}
                    />
                  }
                />

                <DashboardPanel
                  testId="resource-kpi-cpu"
                  icon={<Cpu size={13} aria-hidden="true" />}
                  label={t('resourceCpuRate')}
                  value={formatCpuPercent(latestAggregateRates.cpuPercent)}
                  sublabel={formatCjkSpacing(
                    `${t('resourceCumulative', {
                      value: formatDurationUs(displayedTotals.cpuTimeUs),
                    })} · ${displayedTotals.pollCount} ${t('resourcePolls')} · ${t('resourceMaxPoll')} ${formatDurationUs(displayedTotals.maxPollUs)}`,
                  )}
                  hoveredBadge={splitByModule ? hoveredModuleInfo?.cpu : null}
                  chart={
                    <StackedAreaChart
                      testId="resource-chart-cpu"
                      sampleCount={stream.history.length}
                      series={moduleSeries.cpu}
                      stacked={splitByModule}
                      hoveredId={hoveredModuleId}
                      onHover={setHoveredModuleId}
                      singleStrokeClass="stroke-emerald-500 dark:stroke-emerald-400"
                      singleFillColor="#10b981"
                      minMaxFloor={5}
                      formatScale={formatCpuPercent}
                    />
                  }
                />

                <DashboardPanel
                  testId="resource-kpi-bus"
                  icon={<Activity size={13} aria-hidden="true" />}
                  label={t('resourceBusThroughput')}
                  value={formatBytesRate(latestAggregateRates.busBytesPerSec)}
                  sublabel={formatCjkSpacing(
                    `${displayedTotals.busMsgs} msg · ${formatBytes(displayedTotals.busBytes)} · ${t('resourceSubsDeliveries')} ${displayedTotals.activeSubscriptions}/${displayedTotals.activeDeliveries}`,
                  )}
                  hoveredBadge={splitByModule ? hoveredModuleInfo?.bus : null}
                  chart={
                    <StackedAreaChart
                      testId="resource-chart-bus"
                      sampleCount={stream.history.length}
                      series={moduleSeries.bus}
                      stacked={splitByModule}
                      hoveredId={hoveredModuleId}
                      onHover={setHoveredModuleId}
                      singleStrokeClass="stroke-violet-500 dark:stroke-violet-400"
                      singleFillColor="#8b5cf6"
                      minMaxFloor={1024}
                      formatScale={formatBytesRate}
                    />
                  }
                />

                <DashboardPanel
                  testId="resource-kpi-disk"
                  icon={<HardDrive size={13} aria-hidden="true" />}
                  label={t('resourceDisk')}
                  value={formatBytes(displayedTotals.diskBytes)}
                  sublabel={formatCjkSpacing(
                    `SQLite ${displayedTotals.sqliteOpenConns}c · ${displayedTotals.sqliteQueries}q · HTTP ${displayedTotals.httpRequests} · ${t('resourceProcessesShort')} ${displayedTotals.processActive}/${displayedTotals.processSpawns}`,
                  )}
                  hoveredBadge={splitByModule ? hoveredModuleInfo?.disk : null}
                  chart={
                    <DiskCompositionChart
                      sandboxBytes={displayedTotals.sandboxDiskBytes}
                      codeBytes={displayedTotals.codeDiskBytes}
                      totalBytes={displayedTotals.diskBytes}
                      moduleDiskSegments={moduleDiskSegments}
                      splitByModule={splitByModule}
                      hoveredModuleId={hoveredModuleId}
                      onHoverModule={setHoveredModuleId}
                    />
                  }
                />
              </div>

              {splitByModule && (
                <div
                  data-testid="resource-layer-legend"
                  className="flex flex-wrap items-center gap-x-4 gap-y-1.5 px-1 pt-0.5"
                >
                  {scopedModules.map((mod, idx) => {
                    const color = colorByModule.get(mod.id) ?? moduleLayerColor(idx);
                    const active = hoveredModuleId === mod.id;
                    const dimmed = hoveredModuleId !== null && !active;
                    return (
                      <span
                        key={mod.id}
                        title={mod.id}
                        onMouseEnter={() => setHoveredModuleId(mod.id)}
                        onMouseLeave={() => setHoveredModuleId(null)}
                        className={cn(
                          'inline-flex cursor-pointer items-center gap-1.5 font-mono text-[11px] transition-opacity',
                          active ? 'text-foreground font-medium' : 'text-muted-foreground',
                          dimmed && 'opacity-45',
                        )}
                      >
                        <span
                          aria-hidden="true"
                          className={cn('size-2 shrink-0 rounded-full', color.dotClass)}
                        />
                        <span>{shortModuleName(mod.id)}</span>
                      </span>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </GlassSection>
      )}
    </m.section>
  );
}
