import { forwardRef, type InputHTMLAttributes, type ReactNode } from 'react';
import { Field } from '@base-ui/react/field';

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
    containerClassName = '',
    className = '',
    id,
    ...props
  },
  ref,
) {
  const invalid = Boolean(errorText);
  return (
    <Field.Root invalid={invalid} className={`m3-field ${containerClassName}`.trim()}>
      {label && <Field.Label className="m3-field-label">{label}</Field.Label>}
      <div className="m3-textfield-box" data-invalid={invalid ? 'true' : 'false'}>
        {leadingIcon && (
          <span aria-hidden="true" style={{ display: 'inline-flex', color: 'var(--md-sys-color-on-surface-variant)' }}>
            {leadingIcon}
          </span>
        )}
        <Field.Control
          ref={ref}
          id={id}
          aria-invalid={invalid || undefined}
          className={`m3-textfield-input ${className}`.trim()}
          {...props}
        />
        {trailingIcon && (
          <span style={{ display: 'inline-flex', alignItems: 'center' }}>{trailingIcon}</span>
        )}
      </div>
      {errorText ? (
        <Field.Error match={true} className="m3-field-support" data-invalid="true">
          {errorText}
        </Field.Error>
      ) : supportingText ? (
        <Field.Description className="m3-field-support">{supportingText}</Field.Description>
      ) : null}
    </Field.Root>
  );
});
