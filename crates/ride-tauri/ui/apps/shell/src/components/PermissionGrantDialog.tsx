import { ArrowUpRight, Check } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Dialog, GlassSection, cn, formatCjkSpacing } from '@ride/ui';
import type { PermissionDecision, PermissionGrantView } from '../state/hostTypes';
import { useBackHandler } from '../state/backStack';
import { describeModulePermission } from '../state/useModuleManager';

const DECISION_OPTIONS: readonly PermissionDecision[] = ['allow', 'ask', 'deny'];

export interface ProviderLinkInfo {
  fullId: string;
  shortName: string;
  isSystem: boolean;
  interactive: boolean;
  targetPermission: string;
}

export function permissionDecisionLabel(
  t: (k: string) => string,
  decision: PermissionDecision,
): string {
  if (decision === 'allow') return t('modulePermissionDecisionAllow');
  if (decision === 'ask') return t('modulePermissionDecisionAsk');
  return t('modulePermissionDecisionDeny');
}

export function resolveEffectiveDecision(grant: PermissionGrantView): PermissionDecision {
  return (
    grant.decision ??
    (grant.in_allow_list || grant.default_permission === 'allow'
      ? 'allow'
      : grant.default_permission === 'approve'
        ? 'ask'
        : 'deny')
  );
}

function permissionDecisionDescription(
  t: (k: string) => string,
  decision: PermissionDecision,
): string {
  if (decision === 'allow') return t('modulePermissionDecisionAllowDesc');
  if (decision === 'ask') return t('modulePermissionDecisionAskDesc');
  return t('modulePermissionDecisionDenyDesc');
}

export function PermissionProviderBadge({
  providerLink,
  permission,
  testId,
  ariaLabel,
  className,
  onInspect,
}: {
  providerLink: ProviderLinkInfo;
  permission: string;
  testId: string;
  ariaLabel?: string;
  className: string;
  onInspect?: (moduleId: string, permission?: string) => void;
}) {
  const { t } = useTranslation();
  const renderLabel = () => {
    if (providerLink.isSystem) {
      return t('modulePermissionProviderSystem');
    }
    const text = formatCjkSpacing(
      t('modulePermissionFromProvider', { name: providerLink.shortName }),
    );
    const idx = text.indexOf(providerLink.shortName);
    if (idx < 0) return text;
    return (
      <>
        {text.slice(0, idx)}
        <span className="font-mono">{providerLink.shortName}</span>
        {text.slice(idx + providerLink.shortName.length)}
      </>
    );
  };
  if (providerLink.interactive && onInspect) {
    return (
      <button
        type="button"
        title={providerLink.fullId}
        aria-label={ariaLabel}
        data-testid={`${testId}-${permission}`}
        onClick={() => onInspect(providerLink.fullId, providerLink.targetPermission)}
        className={className}
      >
        <span>{renderLabel()}</span>
        <ArrowUpRight size={11} aria-hidden="true" className="shrink-0 opacity-70" />
      </button>
    );
  }
  return <span title={providerLink.fullId}>{renderLabel()}</span>;
}

export function PermissionGrantDialog({
  grant,
  providerLink,
  busy,
  onClose,
  onSelect,
  onInspectModule,
}: {
  grant: PermissionGrantView | null;
  providerLink: ProviderLinkInfo | null;
  busy: boolean;
  onClose: () => void;
  onSelect: (permission: string, decision: PermissionDecision) => void;
  onInspectModule?: (moduleId: string, permission?: string) => void;
}) {
  const { t } = useTranslation();

  useBackHandler(() => {
    if (!busy) onClose();
    return true;
  }, grant !== null);

  if (!grant) {
    return <Dialog open={false} onOpenChange={() => {}} title="" />;
  }

  const summary = formatCjkSpacing(describeModulePermission(t, grant.permission, grant.description));
  const hasHumanTitle = summary !== grant.permission;
  const trimmedReason = grant.reason?.trim() ?? '';
  const distinctReason =
    trimmedReason.length > 0 &&
    trimmedReason !== summary &&
    trimmedReason !== (grant.description?.trim() ?? '')
      ? formatCjkSpacing(trimmedReason)
      : null;
  const effectiveDecision = resolveEffectiveDecision(grant);

  return (
    <Dialog
      open
      dismissible={!busy}
      onOpenChange={(next) => {
        if (!next && !busy) onClose();
      }}
      title={summary}
      description={distinctReason ?? undefined}
      actions={
        <Button variant="tonal" disabled={busy} onClick={onClose}>
          {t('close')}
        </Button>
      }
    >
      <div
        data-testid={`module-perm-dialog-${grant.permission}`}
        className="flex flex-col gap-3.5 text-xs"
      >
        {(hasHumanTitle || providerLink) && (
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[11.5px] text-muted-foreground">
            {hasHumanTitle && (
              <code className="break-all font-mono text-[11.5px] text-muted-foreground select-text">
                {grant.permission}
              </code>
            )}
            {providerLink && (
              <>
                {hasHumanTitle && <span aria-hidden="true">·</span>}
                <PermissionProviderBadge
                  providerLink={providerLink}
                  permission={grant.permission}
                  testId="module-perm-dialog-provider-link"
                  className="ride-pressable inline-flex cursor-pointer items-center gap-0.5 rounded-md px-1.5 py-0.5 -my-0.5 text-[11.5px] text-muted-foreground outline-none hover:bg-primary/10 hover:text-primary focus-visible:ring-2 focus-visible:ring-ring"
                  onInspect={
                    onInspectModule
                      ? (moduleId, targetPermission) => {
                          onClose();
                          onInspectModule(moduleId, targetPermission);
                        }
                      : undefined
                  }
                />
              </>
            )}
          </div>
        )}

        <GlassSection variant="inset">
          <div
            role="radiogroup"
            aria-label={summary}
            className="divide-y divide-glass-lead-line-subtle"
          >
            {DECISION_OPTIONS.map((option) => {
              const selected = option === effectiveDecision;
              return (
                <button
                  key={option}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  disabled={busy}
                  data-testid={`module-perm-${grant.permission}-${option}`}
                  onClick={() => {
                    if (!selected) {
                      onSelect(grant.permission, option);
                    }
                    onClose();
                  }}
                  className="ride-pressable-row flex min-h-[54px] w-full cursor-pointer items-center justify-between gap-3 px-3.5 py-2.5 text-left outline-none select-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px] leading-snug font-medium text-foreground">
                      {permissionDecisionLabel(t, option)}
                    </div>
                    <div className="mt-0.5 text-[11.5px] leading-relaxed text-muted-foreground text-pretty">
                      {permissionDecisionDescription(t, option)}
                    </div>
                  </div>
                  <span
                    aria-hidden="true"
                    className={cn(
                      'flex size-4 shrink-0 items-center justify-center rounded-full border transition-colors',
                      selected
                        ? 'border-primary bg-primary text-primary-foreground'
                        : 'border-muted-foreground/35 bg-transparent',
                    )}
                  >
                    {selected && <Check size={11} strokeWidth={2.6} />}
                  </span>
                </button>
              );
            })}
          </div>
        </GlassSection>
      </div>
    </Dialog>
  );
}
