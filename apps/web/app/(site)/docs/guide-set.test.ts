import { readdirSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { generateStaticParams } from "./[slug]/page";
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
});
