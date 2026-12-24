import type { ReactNode } from 'react';
import { AlertCircle } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { SPRING_DISCLOSURE } from '@ride/ui';

export function StatusMosaicPane({
  tone,
  testId = 'central-status-banner',
  title,
  subtitle,
  actions,
  detailsOpen,
  detailTestId,
  detailContent,
  detailFooter,
}: {
  tone: 'amber' | 'rose';
  testId?: string;
  title: string;
  subtitle?: string | null;
  actions: ReactNode;
  detailsOpen?: boolean;
  detailTestId?: string;
  detailContent?: string;
  detailFooter?: ReactNode;
}) {
  const isRose = tone === 'rose';
  return (
    <div
      data-testid={testId}
      className={
        isRose
          ? 'glass-mosaic-rose flex flex-col gap-2.5 px-4 py-3'
          : 'glass-mosaic-amber flex flex-col gap-2.5 px-4 py-3'
      }
    >
      <div className="flex items-start gap-2.5 text-[13px] leading-snug text-foreground">
        <AlertCircle
          size={15}
          className={
            isRose
              ? 'mt-0.5 shrink-0 text-rose-600 dark:text-rose-400'
              : 'mt-0.5 shrink-0 text-amber-600 dark:text-amber-400'
          }
        />
        <div className="min-w-0 flex-1">
          <div className="font-medium leading-relaxed">{title}</div>
          {subtitle && (
            <div className="mt-0.5 text-xs leading-relaxed text-foreground/85 select-text">{subtitle}</div>
          )}
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-end gap-x-1.5 gap-y-3">{actions}</div>

      <AnimatePresence initial={false}>
        {detailsOpen && detailContent && (
          <m.div
            key="status-mosaic-detail"
            data-testid={detailTestId}
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1, transition: SPRING_DISCLOSURE.enter }}
            exit={{ height: 0, opacity: 0, transition: SPRING_DISCLOSURE.exit }}
            className="overflow-hidden"
          >
            <div
              className={
                isRose
                  ? 'border-t border-rose-500/20 pt-2.5 text-xs'
                  : 'border-t border-amber-500/20 pt-2.5 text-xs'
              }
            >
              <pre className="m-0 max-h-32 overflow-auto font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                {detailContent}
              </pre>
              {detailFooter}
            </div>
          </m.div>
        )}
      </AnimatePresence>
    </div>
  );
}
