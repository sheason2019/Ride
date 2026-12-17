import { Collapsible as BaseCollapsible } from '@base-ui/react/collapsible';
import { cn } from '../lib/utils';

export function Collapsible({ className, ...props }: BaseCollapsible.Root.Props) {
  return (
    <BaseCollapsible.Root
      data-slot="collapsible"
      className={cn(className)}
      {...props}
    />
  );
}

export function CollapsibleTrigger({ className, ...props }: BaseCollapsible.Trigger.Props) {
  return (
    <BaseCollapsible.Trigger
      data-slot="collapsible-trigger"
      className={cn(className)}
      {...props}
    />
  );
}

export function CollapsibleContent({ className, ...props }: BaseCollapsible.Panel.Props) {
  return (
    <BaseCollapsible.Panel
      data-slot="collapsible-content"
      className={cn(
        'h-[var(--collapsible-panel-height)] overflow-hidden transition-[height,opacity] duration-150 ease-[var(--ease-out-quint)] data-[starting-style]:h-0 data-[starting-style]:opacity-0 data-[ending-style]:h-0 data-[ending-style]:opacity-0',
        className,
      )}
      {...props}
    />
  );
}
