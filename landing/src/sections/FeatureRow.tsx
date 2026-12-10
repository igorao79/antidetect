import type { ReactNode } from "react";

interface FeatureRowProps {
  readonly kicker: string;
  readonly title: string;
  readonly body: string;
  readonly art: ReactNode;
  readonly isMirrored?: boolean;
}

/** Copy beside an art panel; sides alternate down the page. */
export function FeatureRow({
  kicker,
  title,
  body,
  art,
  isMirrored = false,
}: FeatureRowProps) {
  return (
    <div
      className={
        isMirrored ? "split feature-row is-mirrored" : "split feature-row"
      }
    >
      <div className="col-5 feature-copy" data-reveal="rise">
        <p className="label kicker">{kicker}</p>
        <h3 className="h3 feature-title">{title}</h3>
        <p className="body">{body}</p>
      </div>
      <div className="col-7 feature-art" data-reveal="clip">
        {art}
      </div>
    </div>
  );
}
