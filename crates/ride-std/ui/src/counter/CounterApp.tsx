import { useCallback, useEffect, useState } from 'react';
import { Minus, Plus, RotateCcw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  GlassSection,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

type CounterOp = 'increment' | 'decrement' | 'reset';

async function readCounterJson(resp: Response): Promise<number> {
  const text = await resp.text();
  let parsed: { count?: unknown; error?: unknown } | null = null;
  if (text) {
    try {
      parsed = JSON.parse(text) as { count?: unknown; error?: unknown };
    } catch {
      if (!resp.ok) {
        throw new Error(text || `HTTP ${resp.status}`);
      }
      throw new Error('Invalid counter response');
    }
  }
  if (!resp.ok) {
    const message =
      parsed && typeof parsed.error === 'string' && parsed.error
        ? parsed.error
        : text || `HTTP ${resp.status}`;
    throw new Error(message);
  }
  if (!parsed || typeof parsed.count !== 'number') {
    throw new Error('Invalid counter response');
  }
  return parsed.count;
}

export function CounterApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [count, setCount] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);

  const loadCount = useCallback(async () => {
    try {
      const resp = await fetch('/api/counter', { method: 'GET' });
      setCount(await readCounterJson(resp));
    } catch (err) {
      showToast(
        formatCjkSpacing(
          t('counterLoadFailed', {
            error: err instanceof Error ? err.message : String(err),
          }),
        ),
        'error',
      );
    }
  }, [showToast, t]);

  useEffect(() => {
    void loadCount();
  }, [loadCount]);

  const runOp = useCallback(
    async (op: CounterOp) => {
      setBusy(true);
      try {
        const resp = await fetch('/api/counter', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ op }),
        });
        setCount(await readCounterJson(resp));
      } catch (err) {
        showToast(
          formatCjkSpacing(
            t('counterUpdateFailed', {
              error: err instanceof Error ? err.message : String(err),
            }),
          ),
          'error',
        );
      } finally {
        setBusy(false);
      }
    },
    [showToast, t],
  );

  return (
    <div
      data-testid="counter-miniapp-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div className="flex-1 overflow-y-auto">
        <SafeArea
          minimum={{
            top: CHROME_TOP_EXPR,
            left: 16,
            right: 16,
            bottom: 32,
          }}
        >
          <div className="mx-auto flex w-full max-w-md flex-col gap-5 pt-6">
            <GlassSection variant="card" data-testid="counter-card">
              <GlassSectionHeader
                title={t('counterTitle')}
                description={formatCjkSpacing(t('counterDescription'))}
              />

              <div className="flex flex-col items-center gap-6 px-6 py-8">
                {count === null ? (
                  <div className="flex h-14 items-center justify-center">
                    <ProgressRing size={24} />
                  </div>
                ) : (
                  <div
                    data-testid="counter-value"
                    className="font-mono text-5xl font-semibold tracking-tight text-foreground tabular-nums select-text"
                  >
                    {count}
                  </div>
                )}

                <div className="flex items-center gap-3">
                  <Button
                    variant="tonal"
                    size="sm"
                    disabled={busy || count === null}
                    data-testid="counter-decrement-btn"
                    onClick={() => void runOp('decrement')}
                  >
                    <Minus size={15} />
                    <span>{t('counterDecrement')}</span>
                  </Button>

                  <Button
                    variant="cobalt"
                    size="sm"
                    disabled={busy || count === null}
                    data-testid="counter-increment-btn"
                    onClick={() => void runOp('increment')}
                  >
                    <Plus size={15} />
                    <span>{t('counterIncrement')}</span>
                  </Button>

                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={busy || count === null || count === 0}
                    data-testid="counter-reset-btn"
                    onClick={() => void runOp('reset')}
                  >
                    <RotateCcw size={14} />
                    <span>{t('counterReset')}</span>
                  </Button>
                </div>
              </div>
            </GlassSection>
          </div>
        </SafeArea>
      </div>

      <L2TopBar
        title={t('counterTitle')}
        onBack={() => void sdk.navigation.goBack()}
        backLabel={t('back')}
      />
    </div>
  );
}
