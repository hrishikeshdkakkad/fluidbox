import { readdirSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { generateStaticParams } from "./[slug]/page";
import { parseMarkdown, type Block, type Inline } from "../../lib/markdown";
import { RELEASES } from "./generated/changelog";
import { GUIDES } from "./generated/content";
import { SEARCH_SECTIONS } from "./generated/search";
import { DOC_LINKS } from "./nav";

describe("published guides", () => {
  it("includes every authored guide in generated content, navigation and search", () => {
    const sources = new URL("../../../../../docs/guides/", import.meta.url);
    const authored = readdirSync(sources, { withFileTypes: true })
      .filter((entry) => entry.isFile() && entry.name.endsWith(".md"))
      .map((entry) => entry.name.slice(0, -3))
      .sort();
    expect(GUIDES.map((guide) => guide.slug).sort()).toEqual(authored);
    expect([...new Set(SEARCH_SECTIONS.map((section) => section.slug))].sort()).toEqual(authored);
    expect(DOC_LINKS.map((link) => link.href).sort()).toEqual(
      [...authored.map((slug) => `/docs/${slug}`), "/docs/api/reference"].sort(),
    );
    // The API guide has its own literal route.
    expect(generateStaticParams().map(({ slug }) => slug).sort()).toEqual(
      authored.filter((slug) => slug !== "api"),
    );
  });

  // A link the parser cannot read reaches the reader as raw markdown.
  it("renders no raw link markup in any guide or release", () => {
    const text = (parts: Inline[]): string[] =>
      parts.flatMap((p) =>
        p.kind === "code" ? [] : "children" in p && p.children ? text(p.children) : [p.text],
      );
    const inlines = (b: Block): Inline[][] => {
      switch (b.kind) {
        case "paragraph":
        case "quote":
          return [b.inline];
        case "list":
          return b.items;
        case "table":
          return [...b.header, ...b.rows.flat()];
        default:
          return [];
      }
    };
    const raw = [...GUIDES.map((g) => [g.slug, g.md]), ...RELEASES.map((r) => [r.version, r.md])]
      .flatMap(([name, md]) =>
        parseMarkdown(md)
          .flatMap(inlines)
          .flatMap(text)
          .filter((t) => /\]\(|\[$|^\]/.test(t))
          .map((t) => `${name}: ${t}`),
      );
    expect(raw).toEqual([]);
  });
});
