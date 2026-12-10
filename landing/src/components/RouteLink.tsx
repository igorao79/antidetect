import type { MouseEvent, ReactNode } from "react";
import { useSite } from "../context";
import { pathFor, type Route } from "../site";

interface RouteLinkProps {
  readonly to: Route;
  readonly className?: string;
  readonly children: ReactNode;
  readonly ariaLabel?: string;
  readonly hrefLang?: string;
  readonly lang?: string;
  readonly ariaCurrent?: boolean;
}

const isPlainClick = (event: MouseEvent): boolean =>
  event.button === 0 &&
  !event.metaKey &&
  !event.ctrlKey &&
  !event.shiftKey &&
  !event.altKey;

/** A link to one of the site's own pages that switches in place, without a page load. */
export function RouteLink({
  to,
  className,
  children,
  ariaLabel,
  hrefLang,
  lang,
  ariaCurrent = false,
}: RouteLinkProps) {
  const { navigate } = useSite();

  const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
    if (!isPlainClick(event)) return;
    event.preventDefault();
    navigate(to);
  };

  return (
    <a
      href={pathFor(to.lang, to.page)}
      className={className}
      aria-label={ariaLabel}
      aria-current={ariaCurrent ? "true" : undefined}
      hrefLang={hrefLang}
      lang={lang}
      onClick={handleClick}
    >
      {children}
    </a>
  );
}
