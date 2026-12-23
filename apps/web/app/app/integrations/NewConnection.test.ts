import { createElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { OwnerPicker } from "../../components/OwnerPicker";
import { NewConnection } from "./NewConnection";

vi.mock("../../components/bits", () => ({
  ModalShell: ({ children }: { children: ReactNode }) => children,
}));

describe("GitHub App connection custody", () => {
  function modal(role: string) {
    return renderToStaticMarkup(createElement(NewConnection, {
      me: { roles: [role] },
      onCreated: () => {},
      onClose: () => {},
    }));
  }

  it("offers personal tokens to members and disables the GitHub App choice", () => {
    const html = modal("member");
    expect(html).toMatch(/<option[^>]*disabled=""[^>]*>GitHub App installation/);
    expect(html).toContain("requires an organization admin or owner");
    expect(html).toContain("Personal access token");
    const picker = renderToStaticMarkup(createElement(OwnerPicker, {
      me: { roles: ["member"] },
      allowPersonal: false,
      value: "organization",
      onChange: () => {},
    }));
    expect(picker).toContain("Ask an organization admin or owner");
    expect(picker).not.toContain("visible to every member");
  });

  it.each(["owner", "admin"])("offers GitHub App custody to an organization %s", (role) => {
    const html = modal(role);
    expect(html).toContain('<option value="github_app">GitHub App installation');
    expect(html).not.toContain("requires an organization admin or owner");
  });
});
