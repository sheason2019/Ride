import { Toaster as Sonner, toast, type ToasterProps } from 'sonner';

export function Toaster({ ...props }: ToasterProps) {
  return (
    <Sonner
      className="toaster group"
      toastOptions={{
        classNames: {
          toast:
            'glass-elevated !rounded-2xl !border-border !text-foreground !shadow-lg',
          description: '!text-muted-foreground',
          actionButton: '!bg-primary !text-primary-foreground !rounded-lg',
          cancelButton: '!bg-secondary !text-secondary-foreground !rounded-lg',
        },
      }}
      {...props}
    />
  );
}

export { toast };
