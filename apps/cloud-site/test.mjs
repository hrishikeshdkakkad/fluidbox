// Fast checks on the files that ship.  node --test test.mjs
import { readFileSync, existsSync, readdirSync } from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";
import { render } from "./docs/build.mjs";
import { commands } from "./docs/source.mjs";
import { handle, looksLikeEmail } from "./api/waitlist.js";
const pub = new URL("./public/", import.meta.url).pathname;
const read = (f) => readFileSync(pub + f, "utf8");
const html = read("index.html"), md = read("index.md"), skill = read("SKILL.md");

test("every local file the page names exists", () => {
  for (const [, f] of (html + read("site.css") + read("docs/index.html") + read("docs/docs.css")).matchAll(/(?:src|href|srcset|content|url)(?:=")?\(?(\/[\w./-]+\.\w+)/g)) assert.ok(existsSync(pub + f), f);
  for (const t of [html, read("docs/index.html")]) for (const [, id] of t.matchAll(/href="#([\w-]+)"/g)) assert.ok(t.includes(`id="${id}"`), id);
});
test("each film has all its frames", () => {
  for (const [dir, n, stills] of [["hero", 96, 7], ["hero-m", 48, 7], ["swarm", 48, 2]]) {
    const files = readdirSync(pub + dir);
    assert.equal(files.filter((f) => /^\d{3}\.avif$/.test(f)).length, n, dir);
    assert.equal(files.filter((f) => /^still-\d{3}\.avif$/.test(f)).length, stills, `${dir} stills`);
    assert.equal(files.length, n + stills, `${dir} has something else in it`);
    const { frames, harness, lead } = JSON.parse(read(`labels/${dir}.json`));
    assert.equal(frames.length, n, `labels for ${dir}`);
    assert.ok(harness[lead]);
    for (const f of frames) assert.ok(f.at.every(([key]) => harness[key]) && f.n.length === 5);
  }
});
test("nothing public says how the service is built", () => {
  const secret = /\b(aws|amazon|lambda|virtual machines?|ec2|s3|kubernetes|docker|containers?|sandbox(es)?|rust|postgres|gateway|architecture|checkpoints?|github|open source)\b/i;
  for (const f of ["index.html", "index.md", "SKILL.md", "llms.txt", "site.js", "common.js", "site.css", "robots.txt", "docs/index.html", "docs/index.md", "docs/commands.json", "docs/docs.js", "docs/docs.css"])
    assert.equal(read(f).match(secret)?.[0], undefined, f);
});
test("the page and its Markdown share a headline and both say it is not open", () => {
  for (const t of [html, md, skill]) { assert.match(t, /elastic fleet of agents for agents/i); assert.match(t, /(isn’t|not) open yet/i); }
});
test("the skill has the frontmatter the format requires", () => {
  const [, front] = skill.split("---\n");
  assert.match(front, /^name: [a-z0-9-]{1,64}$/m);
  assert.ok(front.match(/^description: (.+)$/m)[1].length <= 1024);
});
test("no page text carries a stray em dash or arrow", () => {
  assert.doesNotMatch(html.replace(/<pre>[\s\S]*?<\/pre>/g, ""), /[—→]/);
});

test("the published docs are what the source says", () => {
  for (const [name, text] of Object.entries(render())) assert.equal(read(`docs/${name}`), text, `${name}: run node docs/build.mjs`);
});
test("every command is in all three versions", () => {
  const page = read("docs/index.html"), text = read("docs/index.md"), data = JSON.parse(read("docs/commands.json"));
  for (const c of commands) {
    assert.ok(page.includes(`id="${c.id}"`), c.id);
    assert.ok(text.includes(`\`${c.use}\``), c.id);
    assert.ok(data.commands.some((x) => x.id === c.id && x.example === c.example), c.id);
  }
});
test("the docs stay short", () => assert.ok(read("docs/index.md").split(/\s+/).length < 2000));

const post = (body, headers = {}) => new Request("https://cloud.example/api/waitlist", { method: "POST", body, headers: { "content-type": "application/x-www-form-urlencoded", ...headers } });
const store = () => { const kept = new Map(); return { kept, connected: true, save: async (k, v) => void kept.set(k, v) }; };
test("signing up keeps one private entry for an address, however often", async () => {
  const s = store();
  for (const e of ["Dana%40Acme.test", " dana%40acme.test "]) assert.equal((await handle(post(`email=${e}`), s)).status, 200);
  assert.equal(s.kept.size, 1);
  const [[name, value]] = s.kept;
  assert.doesNotMatch(name, /dana|acme/);
  assert.equal(JSON.parse(value).email, "dana@acme.test");
  assert.equal((await handle(post('{"email":"a@b.co"}', { "content-type": "application/json" }), s)).status, 200);
});
test("what is not a sign-up is refused, and nothing is kept", async () => {
  const s = store();
  assert.equal((await handle(post("email=nope"), s)).status, 400);
  assert.equal((await handle(post("{", { "content-type": "application/json" }), s)).status, 400);
  assert.equal((await handle(post("null", { "content-type": "application/json" }), s)).status, 400);
  assert.equal((await handle(post("email=a%40b.co", { origin: "https://evil.example" }), s)).status, 403);
  assert.equal((await handle(post("email=a%40b.co&website=x"), s)).status, 200);
  assert.equal(s.kept.size, 0);
  for (const bad of ["a@b", "a b@c.co", "<x>@c.co", "a@b.co\nbcc:x@y.co"]) assert.ok(!looksLikeEmail(bad), bad);
});
test("a sign-up that was not saved never says it was", async () => {
  const off = await handle(post("email=a%40b.co"), { connected: false });
  assert.equal(off.status, 503); assert.match((await off.json()).message, /Nothing was saved/);
  const broken = await handle(post("email=a%40b.co"), { connected: true, save: async () => { throw new Error("down"); } });
  assert.equal(broken.status, 502); assert.equal((await broken.json()).ok, false);
});

test("every picture address carries the current version", () => {
  const now = read("site.js").match(/const PICTURES = (\d+)/)[1];
  for (const f of ["index.html", "site.css", "docs/docs.css", "docs/index.html"])
    for (const [, v] of read(f).matchAll(/\/(?:hero|hero-m|swarm)\/(?:still-)?\d{3}\.avif(?:\?v=(\d+))?/g)) assert.equal(v, now, f);
});
