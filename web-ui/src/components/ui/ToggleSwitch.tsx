import { Switch } from '@base-ui/react/switch';

interface ToggleSwitchProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
  size?: 'sm' | 'md';
}

export function ToggleSwitch({
  checked,
  onCheckedChange,
  disabled = false,
  ariaLabel,
  size = 'md',
}: ToggleSwitchProps) {
  const trackSize = size === 'sm' ? 'h-5 w-9' : 'h-6 w-11';
  const thumbSize = size === 'sm' ? 'h-3.5 w-3.5' : 'h-4.5 w-4.5';
  const translateOn = size === 'sm' ? 'data-[checked]:translate-x-[18px]' : 'data-[checked]:translate-x-[22px]';

  return (
    <Switch.Root
      checked={checked}
      onCheckedChange={(val) => onCheckedChange(val)}
      disabled={disabled}
      aria-label={ariaLabel}
      className={`group relative inline-flex ${trackSize} shrink-0 cursor-pointer items-center rounded-full border border-transparent transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-50 bg-border-strong data-[checked]:bg-accent`}
    >
      <Switch.Thumb
        className={`pointer-events-none block ${thumbSize} translate-x-[2.5px] rounded-full bg-white shadow-sm transition-transform duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] ${translateOn}`}
      />
    </Switch.Root>
  );
}
