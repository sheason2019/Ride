import { Switch as BaseSwitch } from '@base-ui/react/switch';
import { cn } from '../lib/utils';

export function Switch({ className, ...props }: BaseSwitch.Root.Props) {
  return (
    <BaseSwitch.Root
      data-slot="switch"
      className={cn(
        'peer inline-flex h-5 w-9 shrink-0 items-center rounded-full border border-transparent bg-foreground/20 p-0.5 shadow-xs transition-colors outline-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:cursor-not-allowed disabled:opacity-45 data-[checked]:bg-primary',
        className,
      )}
      {...props}
    >
      <BaseSwitch.Thumb
        data-slot="switch-thumb"
        className="pointer-events-none block size-4 rounded-full bg-white shadow-sm ring-0 transition-transform duration-150 data-[checked]:translate-x-4 data-[unchecked]:translate-x-0"
      />
    </BaseSwitch.Root>
  );
}
