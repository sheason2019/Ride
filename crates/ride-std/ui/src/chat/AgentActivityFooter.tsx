import { useTranslation } from 'react-i18next';
import { ProgressRing } from '@ride/ui';
import type { LiveState, PromptView } from '../shared/types';

export type AgentActivityPhase = 'pending' | 'working' | 'compacting';

export function deriveAgentActivityPhase(
  liveState: LiveState,
  trailingRow: PromptView | null | undefined,
  sending: boolean,
  agentBusy = false,
): AgentActivityPhase | null {
  const busy = liveState.busy || agentBusy;
  if (!busy && !sending) {
    return null;
  }
  if (liveState.state_label === 'compacting') {
    return 'compacting';
  }
  if (!busy) {
    return 'pending';
  }
  if (!trailingRow || (trailingRow.role !== 'Assistant' && trailingRow.role !== 'Compaction')) {
    return 'pending';
  }
  if (trailingRow.role === 'Compaction' && trailingRow.status === 'Streaming') {
    return 'compacting';
  }
  if (trailingRow.parts.length === 0) {
    return 'pending';
  }
  if (
    trailingRow.status === 'Streaming' &&
    trailingRow.parts.some(
      (part) =>
        ('Thinking' in part && !part.Thinking.ended) ||
        ('Tool' in part && part.Tool.status === 'Running'),
    )
  ) {
    return null;
  }
  return 'working';
}

const PHASE_KEY: Record<AgentActivityPhase, string> = {
  pending: 'agentStatusPending',
  working: 'agentStatusWorking',
  compacting: 'agentStatusCompacting',
};

export function AgentActivityFooter({ phase }: { phase: AgentActivityPhase | null }) {
  const { t } = useTranslation();
  if (!phase) return null;
  const label = t(PHASE_KEY[phase]);
  return (
    <div
      data-testid="agent-activity-footer"
      data-phase={phase}
      role="status"
      aria-live="polite"
      className="mx-auto flex w-full max-w-[760px] items-center gap-2 py-2 text-[12.5px] font-medium text-muted-foreground select-none"
    >
      <ProgressRing size={13} label={label} className="shrink-0 text-primary" />
      <span className="animate-pulse">{label}</span>
    </div>
  );
}
