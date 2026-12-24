import Link from "next/link";
import React from "react";
import { parseMarkdown, type Block, type Inline } from "../../lib/markdown";
import { CodeBlock } from "./CodeBlock";

// Server-rendered markdown for the public docs. All parsing lives in
// lib/markdown.ts (pure, unit-tested); this file only maps blocks to JSX.

const GUIDES_DIR = "docs/guides/";

function InlineSpan({ parts, base }: { parts: Inline[]; base: string }) {
  return (
    <>
      {parts.map((p, i) => {
        if (p.kind === "text") return <React.Fragment key={i}>{p.text}</React.Fragment>;
        if (p.kind === "code") return <code key={i}>{p.text}</code>;
        const inner = p.children ? <InlineSpan parts={p.children} base={base} /> : p.text;
        if (p.kind === "strong") return <strong key={i}>{inner}</strong>;
        if (p.kind === "em") return <em key={i}>{inner}</em>;
        // Links were authored for the repo tree (./governance.md,
        // ../api/openapi.yaml). Rewrite them onto the site routes; anything
        // absolute passes through untouched.
        const href = rewriteHref(p.href, base);
        // An anchor on this page, or a static file with no route to render.
        if (href.startsWith("#") || /^\/[^#]*\.[a-z]+$/.test(href)) {
          return (
            <a key={i} href={href}>
              {inner}
            </a>
          );
        }
        return href.startsWith("/") ? (
          <Link key={i} href={href}>
            {inner}
          </Link>
        ) : (
          <a key={i} href={href} target="_blank" rel="noreferrer">
            {inner}
          </a>
        );
      })}
    </>
  );
}

/** Map docs-tree relative links onto site routes. Guide-to-guide links become
 *  /docs/<slug>; the spec becomes the reference page; any OTHER relative path
 *  (../../policies/default.yaml, a repo file) resolves to its GitHub blob URL
 *  relative to `base`, the folder of the source file — a working link beats a broken relative one. */
export function rewriteHref(href: string, base = GUIDES_DIR): string {
  if (/^[a-z]+:\/\//.test(href) || href.startsWith("#") || href.startsWith("/")) {
    return href;
  }
  const m = href.match(/^(?:\.\/)?([a-z-]+)\.md(#.*)?$/);
  if (m) return `/docs/${m[1]}${m[2] ?? ""}`;
  if (/openapi\.yaml/.test(href)) return "/docs/api/reference";
  try {
    return new URL(
      href,
      `https://github.com/hrishikeshdkakkad/fluidbox/blob/main/${base}`
    ).toString();
  } catch {
    return href;
  }
}

function BlockView({ block, base }: { block: Block; base: string }) {
  switch (block.kind) {
    case "heading": {
      const Tag = (`h${Math.min(block.level + 1, 6)}`) as "h2" | "h3" | "h4" | "h5" | "h6";
      // Source H1s were stripped by the sync script; source h2 renders as h3
      // under the PageHead h1 so the page keeps a single h1.
      return (
        <Tag id={block.id}>
          <a href={`#${block.id}`}>{block.text}</a>
        </Tag>
      );
    }
    case "paragraph":
      return (
        <p>
          <InlineSpan parts={block.inline} base={base} />
        </p>
      );
    case "code":
      return <CodeBlock lang={block.lang} text={block.text} />;
    case "quote":
      return (
        <blockquote>
          <InlineSpan parts={block.inline} base={base} />
        </blockquote>
      );
    case "rule":
      return <hr />;
    case "list": {
      const items = block.items.map((item, i) => (
        <li key={i}>
          <InlineSpan parts={item} base={base} />
        </li>
      ));
      return block.ordered ? <ol>{items}</ol> : <ul>{items}</ul>;
    }
    case "table":
      return (
        <div className="docs-table-wrap">
          <table>
            <thead>
              <tr>
                {block.header.map((cell, i) => (
                  <th key={i}>
                    <InlineSpan parts={cell} base={base} />
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, r) => (
                <tr key={r}>
                  {row.map((cell, c) => (
                    <td key={c}>
                      <InlineSpan parts={cell} base={base} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
  }
}

export function MarkdownView({ md, base = GUIDES_DIR }: { md: string; base?: string }) {
  const blocks = parseMarkdown(md);
  return (
    <div className="docs-body">
      {blocks.map((b, i) => (
        <BlockView key={i} block={b} base={base} />
      ))}
    </div>
  );
}
