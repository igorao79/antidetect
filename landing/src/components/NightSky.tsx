const STAR_COUNT = 72;
const TWINKLE_EVERY = 4;
const SEED = 0x0a0c11;

interface Star {
  readonly x: number;
  readonly y: number;
  readonly r: number;
  readonly opacity: number;
  readonly twinkle: boolean;
  readonly delay: number;
}

/** A small seeded generator (mulberry32), so the server and the client draw the same sky. */
function seeded(seed: number): () => number {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let value = Math.imul(state ^ (state >>> 15), 1 | state);
    value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

const STARS: readonly Star[] = (() => {
  const random = seeded(SEED);
  return Array.from({ length: STAR_COUNT }, (_, index) => ({
    x: random() * 100,
    y: random() * 100,
    r: 0.6 + random() * 1.1,
    opacity: 0.18 + random() * 0.4,
    twinkle: index % TWINKLE_EVERY === 0,
    delay: random() * 6,
  }));
})();

/** The hero's backdrop: a quiet field of stars, a quarter of them twinkling. */
export function NightSky() {
  return (
    <svg className="night-sky" aria-hidden="true">
      {STARS.map((star) => (
        <circle
          key={`${star.x.toFixed(3)}-${star.y.toFixed(3)}`}
          cx={`${star.x.toFixed(2)}%`}
          cy={`${star.y.toFixed(2)}%`}
          r={star.r.toFixed(2)}
          opacity={star.opacity.toFixed(2)}
          className={star.twinkle ? "star is-twinkling" : "star"}
          style={
            star.twinkle
              ? { animationDelay: `${star.delay.toFixed(2)}s` }
              : undefined
          }
          data-loop={star.twinkle ? "" : undefined}
        />
      ))}
    </svg>
  );
}
