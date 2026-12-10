import { ArrowLeftIcon } from "../components/Icons";
import { RouteLink } from "../components/RouteLink";
import { useSite } from "../context";
import type { Inline, LegalBlock, LegalDoc } from "../i18n/types";

function InlineContent({ parts }: { parts: readonly Inline[] }) {
  return (
    <>
      {parts.map((part, index) => {
        const key = `${index}`;
        if (typeof part === "string") return part;
        if ("placeholder" in part) {
          return (
            <span key={key} className="placeholder">
              {part.placeholder}
            </span>
          );
        }
        return (
          <a
            key={key}
            className="text-link"
            href={part.href}
            target="_blank"
            rel="noopener noreferrer"
          >
            {part.text}
          </a>
        );
      })}
    </>
  );
}

function Block({ block }: { block: LegalBlock }) {
  if (block.kind === "p") {
    return (
      <p>
        <InlineContent parts={block.content} />
      </p>
    );
  }
  return (
    <ul>
      {block.items.map((item) => (
        <li key={item.join("")}>
          <InlineContent parts={item} />
        </li>
      ))}
    </ul>
  );
}

export function LegalPage({ doc }: { doc: LegalDoc }) {
  const { t, lang } = useSite();

  return (
    <article className="container legal">
      <RouteLink to={{ lang, page: "home" }} className="text-link legal-back">
        <ArrowLeftIcon size={14} />
        {t.legal.back}
      </RouteLink>
      <h1 className="h2 legal-title">{doc.title}</h1>
      <p className="label">{doc.updated}</p>
      <p className="legal-draft">{t.legal.draft}</p>
      {doc.sections.map((section) => (
        <section key={section.heading} className="legal-section">
          <h2 className="h4">{section.heading}</h2>
          {section.blocks.map((block, index) => (
            <Block key={`${section.heading}-${index}`} block={block} />
          ))}
        </section>
      ))}
    </article>
  );
}
