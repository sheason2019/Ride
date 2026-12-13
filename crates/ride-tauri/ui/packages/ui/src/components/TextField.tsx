import { forwardRef, type InputHTMLAttributes, type ReactNode } from 'react';
import { Field } from '@base-ui/react/field';
import { cn } from '../lib/utils';

export interface TextFieldProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'size'> {
  label?: string;
  supportingText?: string;
  errorText?: string;
  leadingIcon?: ReactNode;
  trailingIcon?: ReactNode;
  containerClassName?: string;
}

export const TextField = forwardRef<HTMLInputElement, TextFieldProps>(function TextField(
  {
    label,
    supportingText,
    errorText,
    leadingIcon,
    trailingIcon,
    containerClassName,
    className,
    id,
    ...props
  },
  ref,
) {
  const invalid = Boolean(errorText);
  return (
    <Field.Root invalid={invalid} className={cn('flex flex-col gap-1.5', containerClassName)}>
      {label && (
        <Field.Label className="text-xs font-medium text-foreground/85">{label}</Field.Label>
      )}
      <div
        data-invalid={invalid ? 'true' : 'false'}
        className={cn(
          'flex h-9 items-center gap-2 rounded-xl border border-glass-field-border bg-glass-field px-3 transition-[color,background-color,box-shadow,border-color] hover:bg-glass-field-hover focus-within:border-ring focus-within:bg-glass-field-focus focus-within:ring-[3px] focus-within:ring-ring/35',
          invalid && 'border-destructive focus-within:border-destructive focus-within:ring-destructive/25',
        )}
      >
        {leadingIcon && (
          <span aria-hidden="true" className="inline-flex text-muted-foreground">
            {leadingIcon}
          </span>
        )}
        <Field.Control
          ref={ref}
          id={id}
          aria-invalid={invalid || undefined}
          className={cn(
            'w-full min-w-0 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground disabled:cursor-not-allowed disabled:opacity-50',
            className,
          )}
          {...props}
        />
        {trailingIcon && <span className="inline-flex items-center">{trailingIcon}</span>}
      </div>
      {errorText ? (
        <Field.Error match={true} data-invalid="true" className="text-xs text-destructive select-text">
          {errorText}
        </Field.Error>
      ) : supportingText ? (
        <Field.Description className="text-xs text-muted-foreground">{supportingText}</Field.Description>
      ) : null}
    </Field.Root>
  );
});
