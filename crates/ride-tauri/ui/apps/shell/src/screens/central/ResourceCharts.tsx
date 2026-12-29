import { useId, useMemo, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { cn, formatCjkSpacing } from '@ride/ui';
import {
  formatBytes,
  shortModuleName,
  type ModuleColorToken,
} from './resourceFormat';

export interface AreaChartSeries {
  id: string;
  color: ModuleColorToken;
  values: number[];
}

interface StackedLayer {
  id: string;
  color: ModuleColorToken;
  areaPath: string;
  topPath: string;
}

export function StackedAreaChart({
  testId,
  sampleCount,
  series,
  stacked,
  hoveredId,
  onHover,
  singleStrokeClass,
  singleFillColor,
  minMaxFloor,
  formatScale,
}: {
  testId: string;
  sampleCount: number;
  series: AreaChartSeries[];
  stacked: boolean;
  hoveredId: string | null;
  onHover: (id: string | null) => void;
  singleStrokeClass: string;
  singleFillColor: string;
  minMaxFloor: number;
  formatScale: (val: number) => string;
}) {
  const gradId = useId();
  const width = 320;
  const height = 88;
  const padTop = 16;
  const padBottom = 2;
  const plotH = height - padTop - padBottom;

  const computed = useMemo(() => {
    const n = sampleCount;
    if (n === 0 || series.length === 0) {
      return {
        maxVal: minMaxFloor,
        aggregateLine: '',
        aggregateArea: '',
        layers: [] as StackedLayer[],
      };
    }

    const totals: number[] = new Array(n).fill(0);
    const cumulative: number[][] = Array.from({ length: n }, () =>
      new Array(series.length).fill(0),
    );

    for (let t = 0; t < n; t += 1) {
      let acc = 0;
      for (let sIdx = 0; sIdx < series.length; sIdx += 1) {
        acc += series[sIdx].values[t] ?? 0;
        cumulative[t][sIdx] = acc;
      }
      totals[t] = acc;
    }

    const maxVal = Math.max(minMaxFloor, ...totals);
    const xAt = (t: number) => (n === 1 ? width : (t / Math.max(n - 1, 1)) * width);
    const yAt = (v: number) => {
      const ratio = Math.min(1, Math.max(0, v / maxVal));
      return height - padBottom - ratio * plotH;
    };

    const makeTopPath = (ys: number[]) => {
      if (ys.length === 1) {
        return `M 0 ${ys[0].toFixed(1)} L ${width} ${ys[0].toFixed(1)}`;
      }
      return ys
        .map((y, t) => `${t === 0 ? 'M' : 'L'} ${xAt(t).toFixed(1)} ${y.toFixed(1)}`)
        .join(' ');
    };

    const aggYs = totals.map(yAt);
    const aggregateLine = makeTopPath(aggYs);
    const aggregateArea = `${aggregateLine} L ${width} ${height - padBottom} L 0 ${height - padBottom} Z`;

    const layers: StackedLayer[] = [];
    if (stacked) {
      for (let sIdx = 0; sIdx < series.length; sIdx += 1) {
        const item = series[sIdx];
        const topYs = cumulative.map((row) => yAt(row[sIdx]));
        const botYs = cumulative.map((row) => yAt(sIdx === 0 ? 0 : row[sIdx - 1]));

        const topPath = makeTopPath(topYs);
        let areaPath: string;
        if (n === 1) {
          areaPath = `M 0 ${topYs[0].toFixed(1)} L ${width} ${topYs[0].toFixed(1)} L ${width} ${botYs[0].toFixed(1)} L 0 ${botYs[0].toFixed(1)} Z`;
        } else {
          const backEdge = botYs
            .map((y, t) => ({ x: xAt(t), y }))
            .reverse()
            .map(({ x, y }) => `L ${x.toFixed(1)} ${y.toFixed(1)}`)
            .join(' ');
          areaPath = `${topPath} ${backEdge} Z`;
        }

        layers.push({ id: item.id, color: item.color, areaPath, topPath });
      }
    }

    return { maxVal, aggregateLine, aggregateArea, layers };
  }, [sampleCount, series, stacked, minMaxFloor, plotH]);

  return (
    <div
      data-testid={testId}
      data-layered={stacked ? 'true' : 'false'}
      className="relative h-24 w-full"
    >
      <span className="pointer-events-none absolute top-0 right-0 z-10 font-mono text-[10px] leading-none text-muted-foreground/75 tabular-nums">
        {formatScale(computed.maxVal)}
      </span>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        preserveAspectRatio="none"
        className="h-full w-full overflow-visible"
      >
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={singleFillColor} stopOpacity="0.28" />
            <stop offset="100%" stopColor={singleFillColor} stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {stacked ? (
          computed.layers.map((layer) => {
            const dimmed = hoveredId !== null && hoveredId !== layer.id;
            const highlighted = hoveredId === layer.id;
            return (
              <g
                key={layer.id}
                data-testid={`${testId}-layer-${layer.id}`}
                onMouseEnter={() => onHover(layer.id)}
                onMouseLeave={() => onHover(null)}
                className="cursor-pointer"
              >
                <path
                  d={layer.areaPath}
                  fill={layer.color.fill}
                  fillOpacity={highlighted ? 0.62 : dimmed ? 0.14 : 0.4}
                />
                <path
                  d={layer.topPath}
                  fill="none"
                  stroke={layer.color.stroke}
                  strokeWidth={highlighted ? 2 : 1.2}
                  strokeOpacity={dimmed ? 0.25 : 0.9}
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  vectorEffect="non-scaling-stroke"
                />
              </g>
            );
          })
        ) : computed.aggregateArea ? (
          <>
            <path d={computed.aggregateArea} fill={`url(#${gradId})`} />
            <path
              d={computed.aggregateLine}
              fill="none"
              className={singleStrokeClass}
              strokeWidth="1.75"
              strokeLinecap="round"
              strokeLinejoin="round"
              vectorEffect="non-scaling-stroke"
            />
          </>
        ) : null}
      </svg>
    </div>
  );
}

export function DiskCompositionChart({
  sandboxBytes,
  codeBytes,
  totalBytes,
  moduleDiskSegments,
  splitByModule,
  hoveredModuleId,
  onHoverModule,
}: {
  sandboxBytes: number;
  codeBytes: number;
  totalBytes: number;
  moduleDiskSegments: Array<{
    id: string;
    bytes: number;
    color: ModuleColorToken;
  }>;
  splitByModule: boolean;
  hoveredModuleId: string | null;
  onHoverModule: (id: string | null) => void;
}) {
  const { t } = useTranslation();
  const denom = Math.max(1, totalBytes);
  const dataPct = Math.round((sandboxBytes / denom) * 100);
  const codePct = Math.max(0, 100 - dataPct);
  const nonZeroSegments = moduleDiskSegments.filter((s) => s.bytes > 0);

  return (
    <div
      data-testid="resource-chart-disk"
      data-layered={splitByModule ? 'true' : 'false'}
      className="flex h-24 flex-col justify-end gap-3 pb-1"
    >
      <div className="flex h-3 w-full overflow-hidden rounded-full bg-glass-inset">
        {splitByModule ? (
          nonZeroSegments.map((seg) => {
            const pct = (seg.bytes / denom) * 100;
            const dimmed = hoveredModuleId !== null && hoveredModuleId !== seg.id;
            return (
              <div
                key={seg.id}
                data-testid={`resource-disk-layer-${seg.id}`}
                title={`${seg.id}: ${formatBytes(seg.bytes)}`}
                onMouseEnter={() => onHoverModule(seg.id)}
                onMouseLeave={() => onHoverModule(null)}
                className="h-full cursor-pointer transition-[width,opacity] duration-200 ease-out motion-reduce:transition-none"
                style={{
                  width: `${Math.max(pct, 2)}%`,
                  backgroundColor: seg.color.fill,
                  opacity: dimmed ? 0.22 : 0.88,
                }}
              />
            );
          })
        ) : (
          <>
            {sandboxBytes > 0 && (
              <div
                className="h-full bg-amber-500/80 transition-[width] duration-300 ease-out motion-reduce:transition-none"
                style={{ width: `${Math.max(dataPct, 3)}%` }}
              />
            )}
            {codeBytes > 0 && (
              <div
                className="h-full bg-sky-500/60 transition-[width] duration-300 ease-out motion-reduce:transition-none"
                style={{ width: `${Math.max(codePct, 3)}%` }}
              />
            )}
          </>
        )}
      </div>

      {splitByModule ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-[10.5px] text-muted-foreground tabular-nums">
          {nonZeroSegments.slice(0, 3).map((seg) => (
            <span key={seg.id} className="inline-flex items-center gap-1">
              <span
                aria-hidden="true"
                className={cn('size-1.5 rounded-full', seg.color.dotClass)}
              />
              <span className="max-w-[96px] truncate">{shortModuleName(seg.id)}</span>
              <span className="text-foreground/85">{formatBytes(seg.bytes)}</span>
            </span>
          ))}
        </div>
      ) : (
        <div className="flex items-center gap-4 font-mono text-[11px] text-muted-foreground tabular-nums">
          <span className="inline-flex items-center gap-1.5">
            <span aria-hidden="true" className="size-1.5 rounded-full bg-amber-500/80" />
            {formatCjkSpacing(`${t('resourceDiskData')} ${formatBytes(sandboxBytes)}`)}
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span aria-hidden="true" className="size-1.5 rounded-full bg-sky-500/60" />
            {formatCjkSpacing(`${t('resourceDiskCode')} ${formatBytes(codeBytes)}`)}
          </span>
        </div>
      )}
    </div>
  );
}

export function DashboardPanel({
  testId,
  icon,
  label,
  value,
  sublabel,
  hoveredBadge,
  chart,
}: {
  testId: string;
  icon: ReactNode;
  label: string;
  value: string;
  sublabel: string;
  hoveredBadge?: {
    name: string;
    value: string;
    dotClass: string;
  } | null;
  chart: ReactNode;
}) {
  return (
    <div
      data-testid={testId}
      className="flex min-w-0 flex-col gap-3 rounded-xl border border-glass-lead-line-subtle px-4 py-3.5"
    >
      <div className="flex min-w-0 flex-col gap-1">
        <div className="flex min-w-0 items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <span className="shrink-0">{icon}</span>
            <span className="truncate">{label}</span>
          </div>
          {hoveredBadge && (
            <span className="inline-flex max-w-[60%] items-center gap-1.5 truncate font-mono text-[11px] text-foreground tabular-nums">
              <span
                aria-hidden="true"
                className={cn('size-1.5 shrink-0 rounded-full', hoveredBadge.dotClass)}
              />
              <span className="truncate text-muted-foreground">{hoveredBadge.name}</span>
              <span className="shrink-0 font-medium">{hoveredBadge.value}</span>
            </span>
          )}
        </div>

        <div className="min-w-0">
          <div className="truncate font-mono text-[21px] leading-tight font-semibold tracking-tight text-foreground tabular-nums">
            {value}
          </div>
          <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground tabular-nums">
            {sublabel}
          </div>
        </div>
      </div>

      <div className="mt-auto">{chart}</div>
    </div>
  );
}
