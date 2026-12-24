// POST /api/waitlist  email=you@company.com   (form or JSON)
// Each address is one private file, named by its hash, so signing up twice keeps
// one entry and nobody can learn from the answer whether an address was there.
import { createHash } from "node:crypto";

const say = (status, message) =>
  Response.json({ ok: status === 200, message }, { status, headers: { "Cache-Control": "no-store" } });

export const looksLikeEmail = (s) => s.length <= 254 && /^[^\s@<>"',;:()[\]\\]+@[a-z0-9-]+(\.[a-z0-9-]+)+$/i.test(s);

async function saveToBlob(name, body) {
  const { put } = await import("@vercel/blob");
  // The same address has the same name, so a second sign-up replaces the first.
  await put(name, body, { access: "private", contentType: "application/json", allowOverwrite: true });
}

export async function handle(request, { save, connected }) {
  const from = request.headers.get("origin");
  if (from && new URL(from).host !== new URL(request.url).host) return say(403, "Sign up on the FluidBox site.");
  if (Number(request.headers.get("content-length") ?? 0) > 4096) return say(413, "That is too long to be an email address.");
  let fields;
  try {
    const text = (await request.text()).slice(0, 4096);
    fields = request.headers.get("content-type")?.includes("json") ? JSON.parse(text) : Object.fromEntries(new URLSearchParams(text));
  } catch { return say(400, "Send an email address."); }
  const done = "You’re on the list. We’ll email you an invitation.";
  if (fields?.website) return say(200, done); // only a bot fills the hidden field
  const email = String(fields?.email ?? "").trim().toLowerCase();
  if (!looksLikeEmail(email)) return say(400, "That doesn’t look like an email address. Check it and try again.");
  if (!connected) return say(503, "Sign-up isn’t switched on yet. Nothing was saved.");
  try {
    await save(`waitlist/${createHash("sha256").update(email).digest("hex")}.json`, JSON.stringify({ email, at: new Date().toISOString() }));
  } catch (e) {
    console.error("waitlist: could not save", e?.name); // never the address
    return say(502, "We couldn’t save that. Try again in a minute.");
  }
  return say(200, done);
}

export const POST = (request) =>
  handle(request, { save: saveToBlob, connected: !!(process.env.BLOB_READ_WRITE_TOKEN || process.env.BLOB_STORE_ID) });
