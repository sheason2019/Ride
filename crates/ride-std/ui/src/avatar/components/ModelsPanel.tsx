import { useRef } from 'react';
import { Check, Download, FolderOpen, Trash2 } from 'lucide-react';
import {
  Badge,
  Button,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
} from '@ride/ui';
import {
  OPEN_SOURCE_VRM_CATALOG,
  type OpenSourceVrmEntry,
} from '../protocol/schema';

export interface CachedFileSummary {
  id: string;
  name: string;
  kind: 'vrm' | 'vrma';
  sizeBytes: number;
}

export interface ModelsPanelProps {
  activeModelId: string;
  busyModelId: string | null;
  errorText: string | null;
  cachedFiles: readonly CachedFileSummary[];
  onSelectCatalogEntry: (entry: OpenSourceVrmEntry) => void;
  onImportLocalFile: (file: File) => void;
  onSelectCachedFile: (id: string) => void;
  onDeleteCachedFile: (id: string) => void;
}

function formatMb(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function ModelsPanel({
  activeModelId,
  busyModelId,
  errorText,
  cachedFiles,
  onSelectCatalogEntry,
  onImportLocalFile,
  onSelectCachedFile,
  onDeleteCachedFile,
}: ModelsPanelProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const cachedIds = new Set(cachedFiles.map((f) => f.id));

  return (
    <div className="flex flex-col gap-4">
      <GlassSection variant="card">
        <GlassSectionHeader
          title="开源 VRM 角色模型目录"
          description="按需从官方仓库拉取并缓存在本地浏览器 IndexedDB，不占用 Git 仓库体积"
          actions={
            <Button variant="cobalt" size="sm" onClick={() => inputRef.current?.click()}>
              <FolderOpen size={14} />
              导入 .vrm / .vrma
            </Button>
          }
        />

        <input
          ref={inputRef}
          type="file"
          accept=".vrm,.vrma"
          className="hidden"
          onChange={(e) => {
            const file = e.target.files?.[0];
            if (file) onImportLocalFile(file);
            e.target.value = '';
          }}
        />

        {errorText ? (
          <div className="glass-mosaic-rose px-4 py-2.5 text-xs text-destructive">
            {errorText}
          </div>
        ) : null}

        <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
          {OPEN_SOURCE_VRM_CATALOG.map((entry) => {
            const isActive = activeModelId === entry.id;
            const isCached =
              entry.kind === 'procedural' || entry.kind === 'vrm-local' || cachedIds.has(entry.id);
            const isBusy = busyModelId === entry.id;
            return (
              <div
                key={entry.id}
                className="flex min-h-[56px] items-center justify-between gap-3 px-4 py-2.5"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-sm font-medium text-foreground">
                      {entry.name}
                    </span>
                    <Badge variant="secondary" className="font-mono text-[10px]">
                      {entry.sizeHint}
                    </Badge>
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {entry.author} · {entry.license}
                  </div>
                </div>
                <Button
                  variant={isActive ? 'cobalt' : 'tonal'}
                  size="sm"
                  disabled={busyModelId !== null}
                  onClick={() => onSelectCatalogEntry(entry)}
                >
                  {isActive ? (
                    <>
                      <Check size={14} />
                      使用中
                    </>
                  ) : isBusy ? (
                    '加载中…'
                  ) : isCached ? (
                    '切换'
                  ) : (
                    <>
                      <Download size={14} />
                      拉取加载
                    </>
                  )}
                </Button>
              </div>
            );
          })}
        </div>
      </GlassSection>

      <GlassSection variant="card">
        <GlassSectionHeader
          title="本地缓存模型与 VRMA 动作"
          count={cachedFiles.length}
          description="也可直接把 .vrm 或 .vrma 文件拖放到左侧 3D 舞台中加载"
        />
        {cachedFiles.length === 0 ? (
          <GlassSectionEmpty>尚未缓存本地模型文件。</GlassSectionEmpty>
        ) : (
          <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
            {cachedFiles.map((file) => (
              <div
                key={file.id}
                className="flex min-h-[48px] items-center justify-between gap-2 px-4 py-2"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm text-foreground">{file.name}</div>
                  <div className="font-mono text-[11px] text-muted-foreground">
                    {file.kind.toUpperCase()} · {formatMb(file.sizeBytes)}
                  </div>
                </div>
                <div className="flex items-center gap-1.5">
                  <Button
                    variant={activeModelId === file.id ? 'cobalt' : 'tonal'}
                    size="xs"
                    disabled={busyModelId !== null}
                    onClick={() => onSelectCachedFile(file.id)}
                  >
                    加载
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    aria-label={`Remove ${file.name}`}
                    onClick={() => onDeleteCachedFile(file.id)}
                  >
                    <Trash2 size={13} />
                  </Button>
                </div>
              </div>
            ))}
          </div>
        )}
      </GlassSection>
    </div>
  );
}
