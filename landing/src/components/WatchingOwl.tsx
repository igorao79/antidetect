import { useRef } from "react";
import { useWatchingEyes } from "../hooks/use-watching-eyes";

interface WatchingOwlProps {
  /** Prefix for the gradient ids, unique per owl on the page. */
  readonly id: string;
  readonly label?: string;
  readonly className?: string;
}

const EYES = [196, 316] as const;

/** Owl's app icon, drawn so its pupils can follow the pointer and blink. */
export function WatchingOwl({ id, label, className }: WatchingOwlProps) {
  const svgRef = useRef<SVGSVGElement>(null);
  useWatchingEyes(svgRef);
  const ref = (name: string) => `url(#${id}-${name})`;

  return (
    <svg
      ref={svgRef}
      className={className}
      viewBox="64 64 896 896"
      role={label ? "img" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    >
      <defs>
        <linearGradient id={`${id}-bg`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#2b2456" />
          <stop offset="1" stopColor="#110e22" />
        </linearGradient>
        <radialGradient id={`${id}-glow`} cx="0.5" cy="0.46" r="0.5">
          <stop offset="0" stopColor="#8b6cff" stopOpacity="0.55" />
          <stop offset="1" stopColor="#8b6cff" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${id}-body`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#c9bbff" />
          <stop offset="1" stopColor="#7c5cf0" />
        </linearGradient>
        <linearGradient id={`${id}-disc`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#faf8ff" />
          <stop offset="1" stopColor="#e4dcff" />
        </linearGradient>
        <radialGradient id={`${id}-iris`} cx="0.5" cy="0.45" r="0.55">
          <stop offset="0" stopColor="#ffd166" />
          <stop offset="1" stopColor="#f59e0b" />
        </radialGradient>
      </defs>
      <rect x="64" y="64" width="896" height="896" rx="200" fill={ref("bg")} />
      <rect
        x="64"
        y="64"
        width="896"
        height="896"
        rx="200"
        fill={ref("glow")}
      />
      <g transform="translate(160 146) scale(1.375)">
        <ellipse
          cx="256"
          cy="480"
          rx="150"
          ry="14"
          fill="#000"
          opacity="0.28"
        />
        <path
          fill={ref("body")}
          d="M118 60C148 104 178 128 214 138Q256 126 298 138C334 128 364 104 394 60C424 122 442 186 442 250C442 382 360 460 256 472C152 460 70 382 70 250C70 186 88 122 118 60Z"
        />
        <path
          fill="#5b3fd0"
          opacity="0.85"
          d="M100 300C108 366 148 418 212 446C164 404 134 354 124 300ZM412 300C404 366 364 418 300 446C348 404 378 354 388 300Z"
        />
        <path
          fill={ref("disc")}
          d="M256 186C228 154 154 156 130 206C110 254 138 318 196 330C228 336 248 352 256 378C264 352 284 336 316 330C374 318 402 254 382 206C358 156 284 154 256 186Z"
        />
        <g className="owl-eyes" data-loop>
          {EYES.map((cx) => (
            <g key={cx}>
              <circle cx={cx} cy="252" r="50" fill={ref("iris")} />
              <g data-pupil className="owl-pupil">
                <circle cx={cx} cy="254" r="28" fill="#1b1638" />
                <circle cx={cx + 10} cy="242" r="9" fill="#fff" />
              </g>
            </g>
          ))}
        </g>
        <path fill="#f59e0b" d="M240 304L256 342L272 304Q256 294 240 304Z" />
        <g
          fill="none"
          stroke="#6a4fe0"
          strokeWidth="9"
          strokeLinecap="round"
          strokeLinejoin="round"
          opacity="0.7"
        >
          <path d="M226 398L240 410L254 398" />
          <path d="M258 398L272 410L286 398" />
          <path d="M242 426L256 438L270 426" />
        </g>
        <g fill="#f59e0b">
          <path d="M212 462Q222 482 236 466Q240 480 252 468Q244 458 232 458Q220 456 212 462Z" />
          <path d="M300 462Q290 482 276 466Q272 480 260 468Q268 458 280 458Q292 456 300 462Z" />
        </g>
      </g>
    </svg>
  );
}
