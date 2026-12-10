import type { ReactNode } from "react";

interface IconProps {
  readonly size?: number;
  readonly className?: string;
}

function Stroke({
  size = 16,
  className,
  children,
}: IconProps & { children: ReactNode }) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

export const CheckIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M5 12.5l4.2 4.2L19 7" />
  </Stroke>
);

export const GlobeIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="12" cy="12" r="9" />
    <path d="M3 12h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9S9.5 5.6 12 3z" />
  </Stroke>
);

export const UserIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="12" cy="8" r="3.5" />
    <path d="M5 20c.8-3.6 3.6-5.5 7-5.5s6.2 1.9 7 5.5" />
  </Stroke>
);

export const ArrowDownIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M12 5v14M6 13l6 6 6-6" />
  </Stroke>
);

export const ArrowLeftIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M19 12H5M11 6l-6 6 6 6" />
  </Stroke>
);

export const ExternalIcon = (props: IconProps) => (
  <Stroke size={12} {...props}>
    <path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5" />
  </Stroke>
);

export const PointerIcon = ({ className }: { className?: string }) => (
  <svg
    className={className}
    width="14"
    height="18"
    viewBox="0 0 14 18"
    aria-hidden="true"
  >
    <path
      d="M1 1l11.5 10.2-5.3.6 3 5.1-2 1.1-3-5.2L1.2 16z"
      fill="#e9edf5"
      stroke="#0a0c11"
      strokeWidth="1"
      strokeLinejoin="round"
    />
  </svg>
);
