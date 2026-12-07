import { Tabs as BaseTabs } from '@base-ui/react/tabs';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../lib/utils';

export function Tabs({ className, orientation = 'horizontal', ...props }: BaseTabs.Root.Props) {
  return (
    <BaseTabs.Root
      data-slot="tabs"
      data-orientation={orientation}
      orientation={orientation}
      className={cn('flex flex-col gap-3', className)}
      {...props}
    />
  );
}

const tabsListVariants = cva(
  'inline-flex w-fit items-center justify-center rounded-full p-1 text-muted-foreground',
  {
    variants: {
      variant: {
        default: 'glass-subtle',
        line: 'rounded-none border-b border-border bg-transparent p-0 gap-1',
      },
    },
    defaultVariants: {
      variant: 'default',
    },
  },
);

export function TabsList({
  className,
  variant = 'default',
  ...props
}: BaseTabs.List.Props & VariantProps<typeof tabsListVariants>) {
  return (
    <BaseTabs.List
      data-slot="tabs-list"
      data-variant={variant}
      className={cn(tabsListVariants({ variant }), className)}
      {...props}
    />
  );
}

export function TabsTrigger({ className, ...props }: BaseTabs.Tab.Props) {
  return (
    <BaseTabs.Tab
      data-slot="tabs-trigger"
      className={cn(
        'inline-flex items-center justify-center gap-1.5 rounded-full px-3.5 py-1.5 text-sm font-medium whitespace-nowrap text-muted-foreground transition-all duration-150 outline-none cursor-pointer hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-45 data-[active]:bg-primary/14 data-[active]:text-primary data-[active]:shadow-xs dark:data-[active]:bg-primary/22',
        className,
      )}
      {...props}
    />
  );
}

export function TabsContent({ className, ...props }: BaseTabs.Panel.Props) {
  return (
    <BaseTabs.Panel
      data-slot="tabs-content"
      className={cn('flex-1 outline-none', className)}
      {...props}
    />
  );
}
