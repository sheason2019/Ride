import { Separator as BaseSeparator } from '@base-ui/react/separator';
import { cn } from '../lib/utils';

export function Separator({
  className,
  orientation = 'horizontal',
  ...props
}: BaseSeparator.Props) {
  return (
    <BaseSeparator
      data-slot="separator"
      orientation={orientation}
      className={cn(
        'shrink-0 bg-border data-[orientation=horizontal]:h-px data-[orientation=horizontal]:w-full data-[orientation=vertical]:h-full data-[orientation=vertical]:w-px',
        className,
      )}
      {...props}
    />
  );
}
