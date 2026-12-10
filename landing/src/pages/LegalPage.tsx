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
  const { t } = useSite();

  return (
    <div className="container legal">
      <h1 className="section-title">{doc.title}</h1>
      <p className="section-subtitle">{doc.updated}</p>
      <p className="placeholder legal-draft">{t.legal.draft}</p>
      {doc.sections.map((section) => (
        <section key={section.heading}>
          <h2>{section.heading}</h2>
          {section.blocks.map((block, index) => (
            <Block key={`${section.heading}-${index}`} block={block} />
          ))}
        </section>
      ))}
    </div>
  );
}
