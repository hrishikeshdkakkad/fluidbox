// The reader switch and the command finder. Without this script every command is
// still on the page, closed, and the Markdown is one link away.
const page = document.documentElement;
const readers = [...document.querySelectorAll("[data-reader]")];
function read(as) {
  page.classList.toggle("as-agent", as === "agent");
  for (const b of readers) b.setAttribute("aria-pressed", b.dataset.reader === as);
}
for (const b of readers) b.addEventListener("click", () => {
  read(b.dataset.reader);
  history.replaceState(null, "", b.dataset.reader === "agent" ? "#agent" : location.pathname);
});

const find = document.querySelector("#find");
const all = [...document.querySelectorAll(".list details")];
const none = document.querySelector(".none");
// Words people type that say nothing about which command they need.
const filler = new Set("a an the i to do how my me is it of on for want can and what".split(" "));
function filter() {
  const words = find.value.toLowerCase().split(/[^a-z0-9-]+/).filter((w) => w && !filler.has(w));
  let left = [];
  for (const d of all) {
    d.hidden = !words.every((w) => d.dataset.words.includes(w));
    if (!d.hidden) left.push(d);
  }
  if (words.length) for (const d of all) d.open = left.length === 1 && d === left[0];
  none.hidden = left.length > 0;
}
find.addEventListener("input", filter);
none.querySelector("button").addEventListener("click", () => { find.value = ""; filter(); find.focus(); });

// A link straight to a command opens it.
function arrive() {
  read(location.hash === "#agent" ? "agent" : "person");
  const d = location.hash.length > 1 && document.getElementById(location.hash.slice(1));
  if (d?.tagName === "DETAILS") { d.open = true; d.scrollIntoView(); }
}
addEventListener("hashchange", arrive);
arrive();

const links = [...document.querySelectorAll(".side a")];
const spy = new IntersectionObserver((seen) => {
  for (const s of seen) if (s.isIntersecting)
    for (const a of links) a.toggleAttribute("aria-current", a.hash === `#${s.target.id}`);
}, { rootMargin: "-15% 0px -75% 0px" });
document.querySelectorAll(".body>section").forEach((s) => spy.observe(s));
